//! A fake BlueNRG-2 on virtual time that refuses what [`wrist_bluenrg2::Scheduler`] refuses, with the
//! chip's own codes.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use wrist_ble::bt_hci::param::PrivacyMode;
use wrist_ble::{
    Activities, AddrKind, Admits, AdvParams, AdvReport, AttRef, BdAddr, BondOp, Bytes, Cccd, Change, ChipInfo, ConnHandle, ConnParams, DiscoverWhat,
    Duration, Failure, FailureKind, Instant, LeConnRole, LinkParams, LinkStatus, Lost, Micros, Millis, Op, OpId, OpKind, Outcome, PairingEvent,
    PairingStep, PeerAddr, RadioEvent, ResetCause, ScanParams, SchedKind, Schedule, ServerAttr, ServiceRef, CharRef, Snapshot, Reason,
    SixDigits, MAX_LINKS,
};
use bluenrg2::BleStatus;
use wrist_bluenrg2::driver::Unanswered;
use wrist_bluenrg2::ops::{refusal, refused, unanswered};
use wrist_bluenrg2::{L2CAP_TIMEOUT, adv_period, anchor_reading, interval_ns, native, Scheduler, CAPABILITIES, INFO};

use crate::peers::{Answers, Keys, Os, Phone, Sensor};
use crate::rng::Rng;

/// The console's TX in the watch's table, which a phone subscribes to.
pub const CONSOLE: ServerAttr = wrist_bluenrg2::wake::ble::server::TX;

/// The payload the chip sends on every link, as the driver suggests it at start.
const SENDS: (u16, Micros) = (wrist_bluenrg2::start::DATA_LENGTH.0, Micros(wrist_bluenrg2::start::DATA_LENGTH.1 as u32));
/// What a sensor sends.
const SENSOR_SENDS: (u16, Micros) = (251, Micros(2120));

/// Connection events before a link that never formed is dropped (Core Vol 6 Part B §4.5.2).
const ESTABLISH_EVENTS: u64 = 6;

/// Connection events from an update's request to its instant.
const INSTANT_EVENTS: u64 = 6;

/// SMP's Unspecified Reason (Core Vol 3 Part H §3.5.5).
const UNSPECIFIED_REASON: Reason = Reason(0x08);

/// From reset to ready, in ms (HARDWARE.md, the Bluetooth module).
const BOOT: (u32, u32) = (200, 600);

/// A refusal the model does not predict, injected to test the core's answer to one.
pub type Divergence = Box<dyn Fn(&Activities, &Change) -> Option<SchedKind>>;

/// What happened on air, for the checks that read the truth rather than the core's view of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "a record kept by tests")]
pub enum Note {
    Submitted { op: Op, accepted: bool },
    /// A link-layer procedure started on a link whose encryption was pending.
    CrossedEncryption(ConnHandle),
    /// A central start while the phone's link had an update pending.
    CentralInUpdate(ConnHandle),
    /// The chip's answer to a peer's parameter request went on air as a refusal.
    RejectedOnAir(ConnHandle),
    /// A notification went on air to the link, which was subscribed.
    Notified(ConnHandle),
    LinkDown { link: ConnHandle, reason: Reason },
    Reset,
    Unpredicted(Change),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Peer {
    Phone(usize),
    Sensor(usize),
}

#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools, reason = "each is one fact about the link on air")]
struct Link {
    handle: ConnHandle,
    role: LeConnRole,
    peer: Peer,
    params: LinkParams,
    /// The central slot this link holds in the time base.
    slot: Option<u8>,
    encrypted: bool,
    /// Encryption started on air and not yet done.
    encrypting: bool,
    /// A procedure was in flight or started while encrypting: the link ends in a MIC failure.
    doomed: bool,
    /// An update this device asked for, until its instant.
    updating: Option<OpId>,
    /// This peripheral's request, until the central answers it.
    asking: Option<OpId>,
    /// The chip gave up on a request here, and refuses any other (HARDWARE.md).
    unanswered: bool,
    /// The peer's own update, until its instant.
    peer_update_until: Option<Instant>,
    /// Updates the central has granted and not yet applied.
    granting: u8,
    /// A granted update on air, until its instant.
    grant_until: Option<Instant>,
    /// The interval a phone's short run at 7.5 ms goes back to, until it does.
    back: Option<u16>,
    /// An update this device asked for has been applied.
    granted: bool,
    subscribed: bool,
    /// A phone's link: the console's TX subscribed.
    console: bool,
    pairing: bool,
    /// The keys it encrypts with are from a pairing on this link.
    new_keys: bool,
}

#[derive(Clone, Copy, Debug)]
enum Do {
    Ready,
    /// A boot nobody asked for ends.
    Rebooted(ResetCause),
    Done(OpId, Result<Outcome, Failure>),
    Deadline(OpId),
    Emit(RadioEvent),
    PhoneConnects(usize),
    EncryptStart(ConnHandle),
    EncryptDone(ConnHandle),
    Mtu(ConnHandle),
    ConsoleOn(ConnHandle),
    /// A short run at 7.5 ms, then back to the interval the link had.
    PeerBurst(ConnHandle),
    PeerUpdate(ConnHandle, Move),
    PeerUpdateApplied(ConnHandle, u16),
    /// The central's answer to this peripheral's request: the parameters it will apply, if any.
    Answered(ConnHandle, OpId, Option<LinkParams>),
    /// The chip gives up waiting for the central's answer.
    Unanswered(ConnHandle, OpId),
    /// A granted update goes on air, once the central's own is in.
    UpdateStarts(ConnHandle, LinkParams, OpId),
    UpdateApplied(ConnHandle, LinkParams, OpId),
    UpdateFailed(ConnHandle, OpId),
    PairRequest(ConnHandle),
    /// A new pairing completes, its bond kept.
    Paired(ConnHandle),
    Confirm(ConnHandle),
    Lost(ConnHandle, Reason),
    SensorConnects(usize, OpId),
    SensorAsks(ConnHandle),
    Reading(ConnHandle),
    Report(u64),
    ScanEnds(u64),
}

/// Where a phone's own update takes its link.
#[derive(Clone, Copy, Debug)]
enum Move {
    To(u16),
    /// Back from its short run, to the interval the link would have had without it.
    Back,
    /// To this interval, unless this device has been granted one.
    Prefers(u16),
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    id: OpId,
    op: Op,
}

#[derive(Clone, Copy, Debug)]
struct SensorState {
    sensor: Sensor,
    on_since: Option<Instant>,
}

#[derive(Clone, Copy, Debug)]
struct PhoneState {
    phone: Phone,
    /// The identity key in the chip's bond with it, if it keeps one.
    bond: Option<u8>,
    /// The address its last link came from.
    on_air: PeerAddr,
    wants: bool,
    link: Option<ConnHandle>,
    /// The bond holds TX subscribed, restored on each encrypted link with no event (HARDWARE.md).
    console: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Power {
    Off,
    Booting,
    Ready,
    /// Reset by itself and waiting to be started again.
    Halted,
    /// Restarting by itself, as after a watchdog reset: up again without a start.
    Rebooting,
}

mod modelled {
    use wrist_ble::{Activities, Admitted, Change, SchedKind, Schedule};
    use wrist_bluenrg2::Scheduler;

    /// The scheduler's state, which moves only as the model admits.
    pub struct Modelled(Activities);

    impl Modelled {
        pub const IDLE: Self = Self(Activities::IDLE);

        pub fn get(&self) -> &Activities {
            &self.0
        }

        pub fn apply(&mut self, change: Change) -> Result<Admitted, SchedKind> {
            let admitted = Scheduler.admit(&self.0, &change)?;
            self.0 = self.0.with(&change, &admitted)?;
            Ok(admitted)
        }
    }
}

use modelled::Modelled;

/// The fake chip and the air around it. Time moves only through [`Fake::advance`].
pub struct Fake {
    now: Instant,
    rng: Rng,
    power: Power,
    acts: Modelled,
    links: [Option<Link>; MAX_LINKS],
    next_handle: u16,
    next_op: u16,
    ops: Vec<Pending>,
    agenda: BinaryHeap<Reverse<(Instant, u64, Item)>>,
    seq: u64,
    out: VecDeque<(Instant, RadioEvent)>,
    phones: Vec<PhoneState>,
    sensors: Vec<SensorState>,
    scan_gen: u64,
    initiating: Option<(OpId, PeerAddr, ConnParams)>,
    divergences: Vec<Divergence>,
    /// Events dropped from here on until this many have gone.
    lose: usize,
    lose_timeouts: bool,
    /// Commands taken from here on whose answer the driver never reads.
    lose_answers: usize,
    /// The centrals advertising that filters takes: the bonds as they stood when it was last made.
    whitelist: Vec<PeerAddr>,
    /// The centrals whose private addresses the chip resolves, with the identity key and the
    /// privacy mode of each; `None` while resolution is off.
    resolving: Option<Vec<(PeerAddr, u8, PrivacyMode)>>,
    /// The mode [`BondOp::Resolve`] leaves its centrals in.
    pub privacy: PrivacyMode,
    /// The chip refuses [`BondOp::Resolve`].
    pub resolve_refused: bool,
    pub notes: Vec<(Instant, Note)>,
}

/// An agenda entry, ordered by time then by when it was scheduled.
#[derive(Clone, Copy, Debug)]
struct Item(Do);

impl PartialEq for Item {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Item {}
impl PartialOrd for Item {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Item {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

fn ms(n: u32) -> Millis {
    Millis(n)
}

fn data_length(link: ConnHandle, (rx, rx_time): (u16, Micros)) -> RadioEvent {
    RadioEvent::DataLength { link, tx: SENDS.0, rx, tx_time: SENDS.1, rx_time }
}

fn interval_ms(p: LinkParams) -> u32 {
    u32::try_from(interval_ns(p.interval) / 1_000_000).unwrap_or(u32::MAX).max(1)
}

fn failure(kind: FailureKind, native: u16) -> Failure {
    Failure { kind, native }
}

/// The scheduler's refusal as the driver reports it.
fn scheduled(kind: SchedKind) -> Failure {
    refusal(BleStatus::new(u8::try_from(native(kind)).expect("a status is one byte")))
}

impl Fake {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            now: Instant(0),
            rng: Rng::new(seed),
            power: Power::Off,
            acts: Modelled::IDLE,
            links: [None; MAX_LINKS],
            next_handle: 0x0801,
            next_op: 1,
            ops: Vec::new(),
            agenda: BinaryHeap::new(),
            seq: 0,
            out: VecDeque::new(),
            phones: Vec::new(),
            sensors: Vec::new(),
            scan_gen: 0,
            initiating: None,
            divergences: Vec::new(),
            lose: 0,
            lose_timeouts: false,
            lose_answers: 0,
            whitelist: Vec::new(),
            resolving: None,
            privacy: PrivacyMode::Device,
            resolve_refused: false,
            notes: Vec::new(),
        }
    }

    #[must_use]
    pub fn now(&self) -> Instant {
        self.now
    }

    /// What the chip's scheduler holds now.
    #[must_use]
    pub fn activities(&self) -> &Activities {
        self.acts.get()
    }

    #[must_use]
    pub fn ready(&self) -> bool {
        self.power == Power::Ready
    }

    /// The centrals the chip keeps a bond with.
    #[must_use]
    pub fn bonds(&self) -> u8 {
        u8::try_from(self.bonded().count()).unwrap_or(u8::MAX)
    }

    /// The addresses of the centrals the chip keeps a bond with, in the order it lists them.
    pub fn bonded(&self) -> impl Iterator<Item = PeerAddr> + '_ {
        self.phones.iter().filter(|p| p.bond.is_some()).map(|p| p.phone.addr)
    }

    /// Whether advertising on air would take `phone`'s connection: filtered, by the identity its
    /// address is or resolves to; directed, from the address it names; and never
    /// from the identity address of a central resolved in network privacy mode (Core Vol 6 Part B
    /// §4.7).
    fn admits(&self, phone: &Phone) -> bool {
        let listed = self.resolving.iter().flatten().find(|(a, ..)| *a == phone.addr);
        let known = !phone.private || listed.is_some_and(|&(_, irk, _)| irk == phone.irk);
        let taken = phone.private || listed.is_none_or(|&(.., mode)| mode != PrivacyMode::Network);
        self.advertising().and_then(|a| a.admits).is_some_and(|a| match a {
            Admits::Anyone => taken,
            Admits::Bonded => taken && known && self.whitelist.contains(&phone.addr),
            Admits::One(to) => taken && !phone.private && phone.addr == to,
        })
    }

    /// Connectable advertising on air.
    #[must_use]
    pub fn advertising(&self) -> Option<AdvParams> {
        self.acts.get().advertising.filter(AdvParams::connectable)
    }

    #[must_use]
    pub fn phone_link(&self) -> Option<(ConnHandle, bool)> {
        self.phone_links().next()
    }

    /// Each phone's link, and whether it is encrypted.
    pub fn phone_links(&self) -> impl Iterator<Item = (ConnHandle, bool)> + '_ {
        self.links.iter().flatten().filter(|l| l.role == LeConnRole::Peripheral).map(|l| (l.handle, l.encrypted))
    }

    /// The link of the phone [`Self::phone_arrives`] or [`Self::phone_joins`] gave as `i`.
    #[must_use]
    pub fn link_of(&self, i: usize) -> Option<ConnHandle> {
        self.phones.get(i)?.link
    }

    /// The earliest time something happens by itself.
    #[must_use]
    pub fn next_at(&self) -> Option<Instant> {
        let queued = self.out.front().map(|(at, _)| *at);
        let agenda = self.agenda.peek().map(|Reverse((at, _, _))| *at);
        [queued, agenda].into_iter().flatten().min()
    }

    /// The next event due by `until`, with its time; the clock moves to it.
    pub fn advance(&mut self, until: Instant) -> Option<(Instant, RadioEvent)> {
        loop {
            if let Some(e) = self.out.pop_front() {
                return Some(e);
            }
            let next = self.agenda.peek().map(|Reverse((at, _, _))| *at);
            if next.is_none_or(|at| at > until) {
                self.now = self.now.max(until);
                return None;
            }
            let Reverse((at, _, Item(what))) = self.agenda.pop()?;
            self.now = self.now.max(at);
            self.happen(what);
            self.audit();
        }
    }

    // --- The world, scripted by tests ---

    /// The chip is reset and brought up: [`RadioEvent::Ready`] follows.
    pub fn start(&mut self) {
        self.wipe();
        self.lose = 0;
        self.power = Power::Booting;
        let boot = self.rng.range(BOOT.0, BOOT.1);
        self.after(ms(boot), Do::Ready);
    }

    /// Held in reset.
    pub fn stop(&mut self) {
        self.wipe();
        self.power = Power::Off;
    }

    /// The chip resets by itself: every link and operation is gone.
    pub fn reset(&mut self, cause: ResetCause) {
        if self.power == Power::Off {
            return;
        }
        self.wipe();
        self.lose = 0;
        self.power = Power::Halted;
        self.notes.push((self.now, Note::Reset));
        self.emit(RadioEvent::ChipReset(cause));
    }

    /// The chip restarts by itself, as the BlueNRG-2 does after a watchdog, lockup or brownout
    /// reset or its updater's command: every link and operation is gone at once, unreported,
    /// and once it has booted it says why, as the translator reports `ACI_BLUE_INITIALIZED`:
    /// [`RadioEvent::Ready`] for a plain start, else [`RadioEvent::ChipReset`]. In its updater it
    /// takes no operation until it is started.
    pub fn reboot(&mut self, cause: ResetCause) {
        if self.power == Power::Off {
            return;
        }
        self.wipe();
        self.lose = 0;
        self.power = Power::Rebooting;
        self.notes.push((self.now, Note::Reset));
        let boot = self.rng.range(BOOT.0, BOOT.1);
        self.after(ms(boot), Do::Rebooted(cause));
    }

    /// The next `n` events are lost; the chip says so in the place of each.
    pub fn lose_events(&mut self, n: usize) {
        self.lose = n;
    }

    /// Every timeout the chip gives on a request the central never answers is lost.
    pub fn lose_timeouts(&mut self) {
        self.lose_timeouts = true;
    }

    /// The answers to the next `n` commands the chip takes are lost.
    pub fn lose_answers(&mut self, n: usize) {
        self.lose_answers = n;
    }

    /// A packet the driver does not know.
    pub fn unknown(&mut self, raw_code: u16) {
        self.emit(RadioEvent::Unknown { raw_code });
    }

    pub fn diverge(&mut self, d: Divergence) {
        self.divergences.push(d);
    }

    /// A phone wanting to connect; it connects at the next advertising event.
    pub fn phone_arrives(&mut self, phone: Phone) -> usize {
        let i = self.phones.iter().position(|p| p.phone.addr == phone.addr).unwrap_or_else(|| {
            self.phones.push(PhoneState { phone, bond: None, on_air: phone.addr, wants: false, link: None, console: false });
            self.phones.len() - 1
        });
        let p = &mut self.phones[i];
        p.bond = match phone.keys {
            Keys::Bonded | Keys::PhoneLost => p.bond.or(Some(phone.irk)),
            Keys::None => p.bond,
            Keys::ChipLost => None,
        };
        p.phone = phone;
        p.wants = true;
        self.try_phone(i);
        i
    }

    /// A phone that connects now beside a phone's link that is up, as to advertising the chip was
    /// given beside it, which the core does not ask for; with no link up it arrives.
    pub fn phone_joins(&mut self, phone: Phone) -> usize {
        let beside = self.phone_link().is_some();
        let i = self.phone_arrives(phone);
        if beside {
            self.connect(i);
        }
        i
    }

    /// The phone hangs up (0x13).
    pub fn phone_leaves(&mut self, i: usize) {
        if i >= self.phones.len() {
            return;
        }
        self.phones[i].wants = false;
        if let Some(h) = self.phones[i].link {
            let at = ms(self.rng.range(5, 30));
            self.after(at, Do::Lost(h, Reason::REMOTE_USER_TERMINATED_CONN));
        }
    }

    /// The phone goes out of range: its link times out (0x08).
    pub fn phone_vanishes(&mut self, i: usize) {
        if i >= self.phones.len() {
            return;
        }
        self.phones[i].wants = false;
        if let Some(l) = self.phones[i].link.and_then(|h| self.link(h)) {
            self.after(Millis(u32::from(l.params.timeout.as_u16()) * 10), Do::Lost(l.handle, Reason::CONN_TIMEOUT));
        }
    }

    /// The phone turns the console's notifications off.
    pub fn phone_unsubscribes(&mut self, i: usize) {
        if let Some(l) = self.phones.get(i).and_then(|p| p.link) {
            self.console(l, Cccd::Off);
        }
    }

    /// TX's configuration descriptor on `link`, as `ACI_GATT_READ_HANDLE_VALUE` reads it.
    #[must_use]
    pub fn read_console_config(&self, link: ConnHandle) -> Option<Cccd> {
        self.link(link).map(|l| if l.console { Cccd::Notify } else { Cccd::Off })
    }

    pub fn sensor_on(&mut self, sensor: Sensor) -> usize {
        let now = self.now;
        if let Some(i) = self.sensors.iter().position(|s| s.sensor.addr == sensor.addr) {
            self.sensors[i] = SensorState { sensor, on_since: Some(now) };
            return i;
        }
        self.sensors.push(SensorState { sensor, on_since: Some(now) });
        self.sensors.len() - 1
    }

    /// The sensor stops: a link to it times out (0x08).
    pub fn sensor_off(&mut self, i: usize) {
        self.sensors[i].on_since = None;
        let links: Vec<_> = self.links.iter().flatten().filter(|l| l.peer == Peer::Sensor(i)).map(|l| (l.handle, l.params.timeout)).collect();
        for (h, timeout) in links {
            self.after(Millis(u32::from(timeout.as_u16()) * 10), Do::Lost(h, Reason::CONN_TIMEOUT));
        }
    }

    /// The clock moves to `now` if nothing is due before it.
    pub fn sync(&mut self, now: Instant) {
        if self.out.is_empty() && self.agenda.peek().is_none_or(|Reverse((at, _, _))| *at > now) {
            self.now = self.now.max(now);
        }
    }

    // --- The radio ---

    /// Accepted or refused at once, as the trait's `submit`.
    ///
    /// # Errors
    ///
    /// The chip refused it.
    pub fn submit(&mut self, op: Op) -> Result<OpId, Failure> {
        let r = self.take(op);
        self.audit();
        self.notes.push((self.now, Note::Submitted { op, accepted: r.is_ok() }));
        match r {
            Ok(id) if self.lose_answers > 0 => {
                self.lose_answers -= 1;
                self.ops.retain(|p| p.id != id);
                Err(unanswered(Unanswered::NoReply))
            }
            r => r,
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let mut links = [None; MAX_LINKS];
        for (out, l) in links.iter_mut().zip(self.links.iter().flatten()) {
            *out = Some(LinkStatus { link: l.handle, role: l.role, peer: self.peer_addr(l.peer), encrypted: Some(l.encrypted) });
        }
        Snapshot {
            at: self.now,
            links,
            advertising: self.acts.get().advertising.is_some(),
            scanning: self.acts.get().scanning.is_some(),
            initiating: self.acts.get().initiating.is_some(),
            anchor: anchor_reading(self.acts.get()),
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm an operation")]
    fn take(&mut self, op: Op) -> Result<OpId, Failure> {
        if self.power != Power::Ready {
            return Err(unanswered(Unanswered::NotTaken));
        }
        if let Some(l) = op.link() {
            if self.link(l).is_none() {
                return Err(refusal(BleStatus::UNKNOWN_CONNECTION_ID));
            }
        }
        match op {
            Op::Advertise(p) => {
                // `ACI_GAP_SET_DISCOVERABLE` while advertising is refused at any interval, as is
                // `ACI_GAP_SET_NON_DISCOVERABLE` with nothing advertising (HARDWARE.md).
                if p.is_some() == self.acts.get().advertising.is_some() {
                    return Err(refused(&op, None, BleStatus::NOT_ALLOWED));
                }
                self.admit(Change::Advertise(p))?;
                let id = self.accept(op);
                // Directed at a central already linked, it ends that link (HARDWARE.md).
                if let Some(Admits::One(to)) = p.and_then(|p| p.admits) {
                    let linked = self.links.iter().flatten().find(|l| matches!(l.peer, Peer::Phone(i) if self.phones[i].on_air == to)).map(|l| l.handle);
                    if let Some(l) = linked {
                        self.after(ms(1), Do::Lost(l, Reason::CONN_TIMEOUT));
                    }
                }
                self.set_adv(p);
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::Scan(Some(p)) => {
                self.admit(Change::Scan(Some(p)))?;
                let id = self.accept(op);
                self.start_scan(p);
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::Scan(None) => {
                let id = self.accept(op);
                if self.acts.get().scanning.is_some() {
                    self.settle(Change::Scan(None));
                    self.scan_gen += 1;
                    self.emit_after(ms(2), RadioEvent::ScanDone);
                }
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::Connect(peer, params) => {
                self.admit(Change::Initiate(Some(params)))?;
                self.central_start();
                let id = self.accept(op);
                self.settle(Change::Initiate(Some(params)));
                self.initiating = Some((id, peer, params));
                self.try_sensor_connect();
                Ok(id)
            }
            Op::CancelConnect => {
                // With nothing initiating it is refused (HARDWARE.md).
                let Some((cid, ..)) = self.initiating.take() else { return Err(refused(&op, None, BleStatus::NOT_ALLOWED)) };
                self.settle(Change::Initiate(None));
                let id = self.accept(op);
                self.done_after(cid, ms(1), Err(refusal(BleStatus::UNKNOWN_CONNECTION_ID)));
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::Disconnect(l, _) => {
                let id = self.accept(op);
                let p = self.link(l).map_or(LinkParams { interval: Duration::from_u16(40), latency: 0, timeout: Duration::from_u16(100) }, |l| l.params);
                let at = interval_ms(p) * self.rng.range(1, 2);
                self.after(ms(at), Do::Lost(l, Reason::CONN_TERMINATED_BY_LOCAL_HOST));
                Ok(id)
            }
            Op::UpdateParams(l, params) => self.update(op, l, params),
            // Accepted with the link's own parameters it goes on air as accepted, and nothing
            // moves (HARDWARE.md); accepted with others it went as a refusal, so the core never does.
            Op::AnswerParamRequest(l, kept) => {
                let id = self.accept(op);
                if kept.is_none() {
                    self.notes.push((self.now, Note::RejectedOnAir(l)));
                }
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::RequestSecurity(l) => self.request_security(op, l),
            // The whitelist cannot change while advertising filters by it (Core Vol 4 Part E
            // §7.8.16), and the command fails with no bond to list (ST's `bluenrg1_gap_aci.h`);
            // with which status is unread.
            Op::Bonds(BondOp::Admit) => {
                if self.acts.get().advertising.is_some_and(|a| a.filters()) || self.bonds() == 0 {
                    return Err(refused(&op, None, BleStatus::COMMAND_DISALLOWED));
                }
                self.whitelist = self.bonded().collect();
                let id = self.accept(op);
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            // Nor can the resolving list while the radio is in use (Core Vol 4 Part E §7.8.44).
            Op::Bonds(BondOp::Resolve) => {
                if self.resolve_refused {
                    return Err(refused(&op, None, BleStatus::UNKNOWN_HCI_COMMAND));
                }
                let a = self.acts.get();
                let scan_ending = self.agenda.iter().any(|Reverse((_, _, Item(what)))| matches!(what, Do::Emit(RadioEvent::ScanDone)));
                if a.advertising.is_some() || a.scanning.is_some() || scan_ending || a.initiating.is_some() {
                    return Err(refused(&op, None, BleStatus::COMMAND_DISALLOWED));
                }
                self.resolving = Some(self.phones.iter().filter_map(|p| Some((p.phone.addr, p.bond?, self.privacy))).collect());
                let id = self.accept(op);
                self.done_after(id, ms(1), Ok(Outcome::Done));
                Ok(id)
            }
            Op::AllowRebond(_) | Op::Passkey(..) | Op::Bonds(_) | Op::Notify(..) | Op::AnswerWrite(..) => {
                let id = self.accept(op);
                if let Op::Notify(l, ..) = op {
                    if self.link(l).is_some_and(|l| l.console) {
                        self.notes.push((self.now, Note::Notified(l)));
                    }
                }
                let outcome = if let Op::Bonds(_) = op { Outcome::Bonds(u8::from(self.phones.iter().any(|p| p.phone.keys == Keys::Bonded))) } else { Outcome::Done };
                self.done_after(id, ms(1), Ok(outcome));
                Ok(id)
            }
            Op::ConfirmNumeric(l, yes) => {
                let id = self.accept(op);
                self.done_after(id, ms(1), Ok(Outcome::Done));
                self.answered(l, yes);
                Ok(id)
            }
            Op::Discover(l, what) => {
                let id = self.accept(op);
                let outcome = self.discover(l, what);
                let trips = match what {
                    DiscoverWhat::Service(_) => 6,
                    DiscoverWhat::Characteristic(..) | DiscoverWhat::Cccd(..) => 10,
                };
                self.gatt_after(id, l, trips, Ok(outcome));
                Ok(id)
            }
            Op::Read(l, _) | Op::Write(l, ..) => {
                let id = self.accept(op);
                let outcome = if let Op::Read(..) = op { Outcome::Value(Bytes::EMPTY) } else { Outcome::Done };
                self.gatt_after(id, l, 1, Ok(outcome));
                Ok(id)
            }
            Op::Subscribe(l, _, cccd) => {
                let id = self.accept(op);
                self.gatt_after(id, l, 1, Ok(Outcome::Done));
                if let Some(link) = self.link_mut(l) {
                    link.subscribed = cccd != Cccd::Off;
                }
                if cccd != Cccd::Off {
                    let first = self.gatt_time(l, 1) + ms(self.rng.range(0, 1_000));
                    self.after(first, Do::Reading(l));
                }
                Ok(id)
            }
        }
    }

    /// Admitted by the model and by every injected divergence, or refused with the chip's code.
    fn admit(&mut self, change: Change) -> Result<(), Failure> {
        let verdict = Scheduler.admit(self.acts.get(), &change);
        let refused = verdict.err().map(|k| (k, false));
        let refused = refused.or_else(|| self.divergences.iter().find_map(|d| d(self.acts.get(), &change)).map(|k| (k, true)));
        match refused {
            None => Ok(()),
            Some((kind, unpredicted)) => {
                if unpredicted {
                    self.notes.push((self.now, Note::Unpredicted(change)));
                }
                Err(scheduled(kind))
            }
        }
    }

    fn accept(&mut self, op: Op) -> OpId {
        let id = OpId(self.next_op);
        self.next_op = self.next_op.wrapping_add(1).max(1);
        self.ops.push(Pending { id, op });
        let deadline = (CAPABILITIES.op_deadline)(op.kind());
        self.after(deadline, Do::Deadline(id));
        id
    }

    fn end(&mut self, id: OpId) -> Option<Op> {
        let i = self.ops.iter().position(|p| p.id == id)?;
        Some(self.ops.remove(i).op)
    }

    fn pending(&self, kind: OpKind, link: ConnHandle) -> Option<OpId> {
        self.ops.iter().find(|p| p.op.kind() == kind && p.op.link() == Some(link)).map(|p| p.id)
    }

    fn set_adv(&mut self, p: Option<AdvParams>) {
        self.settle(Change::Advertise(p));
        for i in 0..self.phones.len() {
            self.try_phone(i);
        }
    }

    fn start_scan(&mut self, p: ScanParams) {
        self.central_start();
        self.settle(Change::Scan(Some(p)));
        self.scan_gen += 1;
        let gen = self.scan_gen;
        let end = CAPABILITIES.discovery_max.map_or(p.duration, |max| p.duration.min(max));
        self.after(end, Do::ScanEnds(gen));
        self.later(20, 200, Do::Report(gen));
    }

    /// A central start beside a phone link whose update is pending loses that link's instant
    /// (PM0257 §4.2.5's round robin), ending it with 0x28.
    fn central_start(&mut self) {
        let now = self.now;
        let hit: Vec<ConnHandle> = self
            .links
            .iter()
            .flatten()
            .filter(|l| l.role == LeConnRole::Peripheral && (l.updating.is_some() || l.peer_update_until.is_some_and(|t| t > now)))
            .map(|l| l.handle)
            .collect();
        for h in hit {
            self.notes.push((now, Note::CentralInUpdate(h)));
            self.after(ms(10), Do::Lost(h, Reason::INSTANT_PASSED));
        }
    }

    fn update(&mut self, op: Op, l: ConnHandle, params: ConnParams) -> Result<OpId, Failure> {
        let link = self.link(l).ok_or(refusal(BleStatus::UNKNOWN_CONNECTION_ID))?;
        // As a peripheral the chip holds one L2CAP request until the central answers it and refuses
        // another with `BLE_STATUS_NOT_ALLOWED` (HARDWARE.md).
        match link.peer {
            Peer::Phone(_) if link.unanswered => return Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::INVALID_PARAMS)),
            Peer::Phone(_) if link.asking.is_some() => return Err(refused(&op, Some(LeConnRole::Peripheral), BleStatus::NOT_ALLOWED)),
            Peer::Sensor(_) if link.updating.is_some() => return Err(refused(&op, Some(LeConnRole::Central), BleStatus::COMMAND_DISALLOWED)),
            _ => {}
        }
        let mut granted = None;
        if let Some(slot) = link.slot {
            // The new slot is held from the moment the chip accepts the update.
            let change = Change::Retime { slot, params };
            self.admit(change)?;
            let admitted = self.acts.apply(change).map_err(scheduled)?;
            granted = admitted.slot;
        }
        self.procedure(l);
        let id = self.accept(op);
        let phone = matches!(link.peer, Peer::Phone(_));
        if let Some(link) = self.link_mut(l) {
            link.updating = Some(id);
            link.asking = phone.then_some(id);
        }
        let iv = interval_ms(link.params);
        let lead = iv * u32::try_from(INSTANT_EVENTS).unwrap_or(6) + self.rng.range(0, iv);
        // The central answers at its next connection event.
        match link.peer {
            Peer::Phone(i) if self.phones[i].phone.asks == Answers::Refuses => self.after(ms(iv), Do::Answered(l, id, None)),
            Peer::Phone(i) if self.phones[i].phone.asks == Answers::Ignores => self.after(ms(iv) + L2CAP_TIMEOUT, Do::Unanswered(l, id)),
            Peer::Phone(i) => {
                let granted = self.phones[i].phone.grant(params.interval_min(), params.interval_max());
                let p = LinkParams { interval: granted, latency: params.latency(), timeout: params.timeout() };
                self.after(ms(iv), Do::Answered(l, id, Some(p)));
            }
            Peer::Sensor(i) if self.sensors[i].sensor.refuses_updates => self.after(ms(lead), Do::UpdateFailed(l, id)),
            Peer::Sensor(_) => {
                let interval = granted.map_or(params.interval_max(), |s| s.interval);
                let p = LinkParams { interval, latency: params.latency(), timeout: params.timeout() };
                self.after(ms(lead), Do::UpdateApplied(l, p, id));
            }
        }
        Ok(id)
    }

    fn request_security(&mut self, op: Op, l: ConnHandle) -> Result<OpId, Failure> {
        let link = self.link(l).ok_or(refusal(BleStatus::UNKNOWN_CONNECTION_ID))?;
        self.procedure(l);
        let id = self.accept(op);
        match link.peer {
            Peer::Phone(i) => {
                let phone = self.phones[i].phone;
                if !link.encrypted && !link.encrypting && !link.pairing {
                    match phone.keys {
                        Keys::Bonded => self.later(20, 60, Do::EncryptStart(l)),
                        _ => self.later(20, 100, Do::PairRequest(l)),
                    }
                }
            }
            Peer::Sensor(_) => {
                let iv = interval_ms(link.params);
                self.after(ms(iv), Do::EncryptStart(l));
            }
        }
        Ok(id)
    }

    /// A procedure on `l`: if encryption is under way it crosses it.
    fn procedure(&mut self, l: ConnHandle) {
        let now = self.now;
        if let Some(link) = self.link_mut(l) {
            if link.encrypting {
                link.doomed = true;
                self.notes.push((now, Note::CrossedEncryption(l)));
            }
        }
    }

    fn discover(&self, l: ConnHandle, what: DiscoverWhat) -> Outcome {
        let sensor = self.link(l).and_then(|link| match link.peer {
            Peer::Sensor(i) => Some(self.sensors[i]),
            Peer::Phone(_) => None,
        });
        let has = sensor.filter(|s| s.on_since.is_some_and(|since| self.now.since(since) >= s.sensor.service_after));
        match what {
            DiscoverWhat::Service(uuid) => Outcome::Service(has.filter(|s| s.sensor.service == uuid).map(|_| ServiceRef { start: AttRef(0x10), end: AttRef(0x1F) })),
            DiscoverWhat::Characteristic(_, uuid) => {
                Outcome::Characteristic(has.filter(|s| s.sensor.characteristic == uuid).map(|_| CharRef { value: AttRef(0x12), cccd: None }))
            }
            DiscoverWhat::Cccd(_, c) => Outcome::Characteristic(has.filter(|_| c.value == AttRef(0x12)).map(|_| CharRef { value: c.value, cccd: Some(AttRef(0x13)) })),
        }
    }

    /// One ATT round trip takes one or two connection events.
    fn gatt_time(&mut self, l: ConnHandle, trips: u32) -> Millis {
        let iv = self.link(l).map_or(50, |link| interval_ms(link.params));
        let mut t = 0;
        for _ in 0..trips {
            t += iv * self.rng.range(1, 2);
        }
        ms(t)
    }

    fn gatt_after(&mut self, id: OpId, l: ConnHandle, trips: u32, r: Result<Outcome, Failure>) {
        let t = self.gatt_time(l, trips);
        self.done_after(id, t, r);
    }

    fn answered(&mut self, l: ConnHandle, yes: bool) {
        let Some(link) = self.link(l) else { return };
        if !link.pairing {
            return;
        }
        if yes {
            if let Peer::Phone(i) = link.peer {
                if let Some(after) = self.phones[i].phone.confirms_after {
                    self.after(after, Do::Confirm(l));
                }
            }
        } else {
            self.pairing_failed(l);
        }
    }

    fn pairing_failed(&mut self, l: ConnHandle) {
        if let Some(link) = self.link_mut(l) {
            link.pairing = false;
        }
        self.end_security(l);
        self.emit(RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Failed(None) }));
    }

    /// A pending security request ends once its pairing or encryption does.
    fn end_security(&mut self, l: ConnHandle) {
        if let Some(id) = self.pending(OpKind::RequestSecurity, l) {
            self.end(id);
        }
    }

    // --- What happens by itself ---

    #[allow(clippy::too_many_lines, reason = "one arm a happening")]
    fn happen(&mut self, what: Do) {
        match what {
            Do::Ready => {
                if self.power == Power::Booting {
                    self.power = Power::Ready;
                    self.emit(RadioEvent::Ready(INFO));
                }
            }
            Do::Rebooted(cause) => {
                if self.power == Power::Rebooting {
                    self.power = if cause == ResetCause::Updater { Power::Halted } else { Power::Ready };
                    self.emit(if cause == ResetCause::PowerOn { RadioEvent::Ready(INFO) } else { RadioEvent::ChipReset(cause) });
                }
            }
            Do::Done(id, r) => {
                if self.end(id).is_some() {
                    self.emit(RadioEvent::Done(id, r));
                }
            }
            Do::Deadline(id) => {
                // One the driver never heard was taken runs on.
                if self.end(id).is_some() {
                    if self.initiating.take_if(|(cid, ..)| *cid == id).is_some() {
                        self.settle(Change::Initiate(None));
                    }
                    self.emit(RadioEvent::Done(id, Err(failure(FailureKind::Timeout, 0xFF))));
                }
            }
            Do::Emit(e) => {
                let link = match e {
                    RadioEvent::DataLength { link, .. } | RadioEvent::Pairing(PairingEvent { link, .. }) => Some(link),
                    _ => None,
                };
                // Nothing is reported on a link after it is down.
                if link.is_none_or(|l| self.link(l).is_some()) {
                    self.emit(e);
                }
            }
            Do::PhoneConnects(i) => self.phone_connects(i),
            Do::EncryptStart(l) => {
                if let Some(link) = self.link_mut(l) {
                    if link.encrypted || link.encrypting {
                        return;
                    }
                    // The peer starts no encryption across its own update.
                    if link.peer_update_until.is_some() {
                        let iv = interval_ms(link.params);
                        self.after(ms(iv), Do::EncryptStart(l));
                        return;
                    }
                    link.encrypting = true;
                    link.doomed |= link.updating.is_some();
                    let crossed = link.doomed;
                    let peer = link.peer;
                    if crossed {
                        self.notes.push((self.now, Note::CrossedEncryption(l)));
                    }
                    let done = match peer {
                        Peer::Phone(i) => {
                            let ((start, _), (lo, hi)) = self.phones[i].phone.encryption();
                            self.rng.range(lo - start, hi - start)
                        }
                        Peer::Sensor(_) => self.link(l).map_or(100, |k| interval_ms(k.params) * 3),
                    };
                    self.after(ms(done), Do::EncryptDone(l));
                }
            }
            Do::EncryptDone(l) => self.encrypted(l),
            Do::Mtu(l) => {
                if self.link(l).is_some() {
                    self.emit(RadioEvent::Mtu(l, CAPABILITIES.gatt.mtu));
                }
            }
            Do::ConsoleOn(l) => self.console(l, Cccd::Notify),
            Do::PeerBurst(l) => {
                let Some(link) = self.link_mut(l) else { return };
                link.back = Some(link.params.interval.as_u16());
                self.after(ms(0), Do::PeerUpdate(l, Move::To(6)));
            }
            Do::PeerUpdate(l, to) => {
                let now = self.now;
                let Some(link) = self.link_mut(l) else { return };
                let iv = interval_ms(link.params);
                // One update on air at a time, and none while encryption starts.
                if link.granting > 0 || link.peer_update_until.is_some() || link.encrypting {
                    self.after(ms(iv), Do::PeerUpdate(l, to));
                    return;
                }
                let units = match to {
                    Move::Prefers(_) if link.granted => return,
                    Move::To(units) | Move::Prefers(units) => units,
                    Move::Back => {
                        let Some(units) = link.back.take() else { return };
                        units
                    }
                };
                let until = now + ms(iv * u32::try_from(INSTANT_EVENTS).unwrap_or(6));
                link.peer_update_until = Some(until);
                self.agenda_at(until, Do::PeerUpdateApplied(l, units));
            }
            Do::PeerUpdateApplied(l, units) => {
                let Some(link) = self.link_mut(l) else { return };
                link.peer_update_until = None;
                link.params.interval = Duration::from_u16(units);
                let p = link.params;
                let fast = link.back.is_some();
                self.emit(RadioEvent::Params { link: l, result: Ok(p) });
                if fast {
                    // Back 300 to 340 ms after 7.5 ms takes hold.
                    let lead = interval_ms(p) * u32::try_from(INSTANT_EVENTS).unwrap_or(6);
                    self.later(300 - lead, 340 - lead, Do::PeerUpdate(l, Move::Back));
                }
            }
            Do::Unanswered(l, id) => {
                let Some(link) = self.link_mut(l) else { return };
                if link.asking != Some(id) {
                    return;
                }
                link.asking = None;
                link.updating = None;
                link.unanswered = true;
                if self.lose_timeouts {
                    self.lose = self.lose.max(1);
                }
                self.emit(RadioEvent::ParamsUnanswered { link: l });
                self.end(id);
            }
            Do::Answered(l, id, granted) => {
                let Some(link) = self.link_mut(l) else { return };
                if link.asking != Some(id) {
                    return;
                }
                link.asking = None;
                if granted.is_none() {
                    link.updating = None;
                }
                let until = link.peer_update_until;
                link.granting += u8::from(granted.is_some());
                self.emit(RadioEvent::ParamsAnswered { link: l, accepted: granted.is_some() });
                if self.end(id).is_some() && granted.is_some() {
                    self.emit(RadioEvent::Done(id, Ok(Outcome::Done)));
                }
                let Some(p) = granted else { return };
                // The central runs one update at a time: this one starts once its own is in.
                self.agenda_at(until.unwrap_or(self.now), Do::UpdateStarts(l, p, id));
            }
            Do::UpdateStarts(l, p, id) => {
                let Some(link) = self.link(l) else { return };
                // And once the grant before it is in.
                if let Some(at) = link.grant_until {
                    self.agenda_at(at, Do::UpdateStarts(l, p, id));
                    return;
                }
                let iv = interval_ms(link.params);
                let lead = iv * u32::try_from(INSTANT_EVENTS).unwrap_or(6) + self.rng.range(0, iv);
                let at = self.now + ms(lead);
                if let Some(link) = self.link_mut(l) {
                    link.grant_until = Some(at);
                }
                self.agenda_at(at, Do::UpdateApplied(l, p, id));
            }
            // A phone's update completes after its answer, and may after a newer ask is taken.
            Do::UpdateApplied(l, p, id) => {
                let Some(link) = self.link_mut(l) else { return };
                if link.updating == Some(id) {
                    link.updating = None;
                }
                link.params = p;
                link.granting = link.granting.saturating_sub(1);
                link.grant_until = None;
                link.granted = true;
                if link.back.is_some() {
                    link.back = Some(p.interval.as_u16());
                }
                self.end(id);
                self.emit(RadioEvent::Params { link: l, result: Ok(p) });
            }
            Do::UpdateFailed(l, id) => {
                let Some(link) = self.link_mut(l) else { return };
                if link.updating != Some(id) {
                    return;
                }
                link.updating = None;
                self.end(id);
                self.emit(RadioEvent::Params { link: l, result: Err(failure(FailureKind::PeerRejected, 0x3B)) });
            }
            Do::PairRequest(l) => self.pair_request(l),
            Do::Paired(l) => {
                if let Some(Peer::Phone(i)) = self.link(l).map(|k| k.peer) {
                    self.phones[i].bond = Some(self.phones[i].phone.irk);
                    self.emit(RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Complete }));
                }
            }
            Do::Confirm(l) => {
                let Some(link) = self.link_mut(l) else { return };
                if !link.pairing {
                    return;
                }
                link.pairing = false;
                link.new_keys = true;
                if let Some(Peer::Phone(i)) = self.link(l).map(|k| k.peer) {
                    self.phones[i].phone.keys = Keys::Bonded;
                    self.phones[i].console = false;
                }
                self.later(20, 60, Do::EncryptStart(l));
            }
            Do::Lost(l, reason) => self.link_down(l, reason),
            Do::SensorConnects(i, id) => self.sensor_connects(i, id),
            Do::SensorAsks(l) => {
                let Some(link) = self.link(l) else { return };
                let Peer::Sensor(i) = link.peer else { return };
                if let Some((_, range)) = self.sensors[i].sensor.asks {
                    self.emit(RadioEvent::PeerParamRequest { link: l, range });
                }
            }
            Do::Reading(l) => self.reading(l),
            Do::Report(gen) => self.report(gen),
            Do::ScanEnds(gen) => {
                if gen == self.scan_gen && self.acts.get().scanning.is_some() {
                    self.settle(Change::Scan(None));
                    self.emit(RadioEvent::ScanDone);
                }
            }
        }
    }

    /// Whether phone `i` would connect to the advertising on air.
    fn would_connect(&self, i: usize) -> bool {
        let p = &self.phones[i];
        p.wants && p.link.is_none() && self.power == Power::Ready && self.admits(&p.phone)
    }

    fn try_phone(&mut self, i: usize) {
        if let Some(adv) = self.advertising().filter(|_| self.would_connect(i)) {
            let period = u32::try_from(adv_period(&adv) / 1_000_000).unwrap_or(1_000);
            let at = self.rng.range(1, period);
            self.after(ms(at), Do::PhoneConnects(i));
        }
    }

    fn phone_connects(&mut self, i: usize) {
        if self.would_connect(i) {
            self.connect(i);
        }
    }

    /// The link of a phone that wants one and has none comes up, the chip up.
    fn connect(&mut self, i: usize) {
        let p = self.phones[i];
        if Scheduler.admit(self.acts.get(), &Change::PeripheralUp).is_err() {
            return;
        }
        let peer = if p.phone.private {
            let [lo, hi] = self.next_handle.to_le_bytes();
            PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([lo, hi, p.phone.addr.addr.raw()[0], 0x99, 0x99, 0x59]) }
        } else {
            p.phone.addr
        };
        self.phones[i].on_air = peer;
        let params = p.phone.connects();
        let Some(h) = self.new_link(LeConnRole::Peripheral, Peer::Phone(i), params, None) else { return };
        self.phones[i].link = Some(h);
        self.settle(Change::PeripheralUp);
        self.emit(RadioEvent::LinkUp { link: h, role: LeConnRole::Peripheral, peer, params: Some(params) });
        if let Some(((lo, hi), rx)) = p.phone.data_length() {
            self.later(lo, hi, Do::Emit(data_length(h, rx)));
        }
        match p.phone.keys {
            Keys::Bonded | Keys::ChipLost if p.phone.encrypts_unasked => {
                let ((lo, hi), _) = p.phone.encryption();
                self.later(lo, hi, Do::EncryptStart(h));
            }
            Keys::Bonded | Keys::ChipLost | Keys::PhoneLost | Keys::None => {}
        }
        let lead = interval_ms(params) * u32::try_from(INSTANT_EVENTS).unwrap_or(6);
        match p.phone.os {
            // 7.5 ms takes hold 750 to 1000 ms after connecting.
            Os::Android if p.phone.keys != Keys::Bonded => self.later(750 - lead, 1_000 - lead, Do::PeerBurst(h)),
            // 48.75 ms takes hold 977 to 991 ms after connecting, or 321 bonded.
            Os::Android17 if p.phone.keys == Keys::Bonded => self.after(ms(321 - lead), Do::PeerUpdate(h, Move::Prefers(39))),
            Os::Android17 => self.later(977 - lead, 991 - lead, Do::PeerUpdate(h, Move::Prefers(39))),
            _ => {}
        }
    }

    /// The phone on `l` writes TX's configuration descriptor, kept in its bond.
    fn console(&mut self, l: ConnHandle, cccd: Cccd) {
        let Some(link) = self.link_mut(l) else { return };
        link.console = cccd == Cccd::Notify;
        if let Peer::Phone(i) = link.peer {
            if self.phones[i].phone.keys == Keys::Bonded {
                self.phones[i].console = cccd == Cccd::Notify;
            }
        }
        self.emit(RadioEvent::ServerSubscribe { link: l, attr: CONSOLE, cccd });
    }

    fn pair_request(&mut self, l: ConnHandle) {
        let Some(link) = self.link(l) else { return };
        if link.pairing || link.encrypted {
            return;
        }
        let Peer::Phone(i) = link.peer else { return };
        let phone = self.phones[i].phone;
        if phone.keys == Keys::PhoneLost {
            let failed = RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Failed(None) });
            let gap = self.rng.range(5, 2_000);
            self.emit(RadioEvent::BondLost);
            self.after(ms(gap), Do::Emit(failed));
            self.phones[i].phone.keys = Keys::None;
            self.phones[i].console = false;
            self.end_security(l);
            return;
        }
        // Refused beside another phone's encrypted link (HARDWARE.md).
        if self.phone_links().any(|(_, encrypted)| encrypted) {
            self.end_security(l);
            self.emit(RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Failed(Some(UNSPECIFIED_REASON)) }));
            return;
        }
        if let Some(link) = self.link_mut(l) {
            link.pairing = true;
        }
        let value = SixDigits::from_low_digits(self.rng.range(0, 999_999));
        self.emit(RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Numeric(value) }));
    }

    fn encrypted(&mut self, l: ConnHandle) {
        let Some(link) = self.link_mut(l) else { return };
        if !link.encrypting {
            return;
        }
        link.encrypting = false;
        if link.doomed {
            self.link_down(l, Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE);
            return;
        }
        let (peer, new_keys) = (link.peer, link.new_keys);
        if let Peer::Phone(i) = peer {
            if self.phones[i].phone.keys == Keys::ChipLost {
                self.end_security(l);
                self.emit(RadioEvent::Encryption { link: l, on: Err(Reason::PIN_OR_KEY_MISSING) });
                return;
            }
        }
        if let Some(link) = self.link_mut(l) {
            link.encrypted = true;
        }
        self.end_security(l);
        // In the chip's order for each (HARDWARE.md, `GAP_PAIRING_COMPLETE`).
        let bonded = matches!(peer, Peer::Phone(i) if self.phones[i].phone.keys == Keys::Bonded);
        let paired = RadioEvent::Pairing(PairingEvent { link: l, step: PairingStep::Complete });
        if bonded && !new_keys {
            self.emit(paired);
        }
        self.emit(RadioEvent::Encryption { link: l, on: Ok(true) });
        if bonded && new_keys {
            self.later(120, 280, Do::Paired(l));
        }
        if let Peer::Phone(i) = peer {
            let kept = self.phones[i].console;
            if let Some(link) = self.link_mut(l) {
                link.console = kept;
            }
            self.later(30, 100, Do::Mtu(l));
            if self.phones[i].phone.console && !kept {
                self.later(300, 450, Do::ConsoleOn(l));
            }
        }
    }

    fn sensor_connects(&mut self, i: usize, id: OpId) {
        let Some((cid, peer, params)) = self.initiating else { return };
        if cid != id || self.sensors[i].sensor.addr != peer || self.sensors[i].on_since.is_none() {
            return;
        }
        let free = self.acts.get().central.iter().position(Option::is_none);
        let admitted = match self.acts.apply(Change::Connected) {
            Ok(a) => a,
            Err(kind) => {
                self.initiating = None;
                self.settle(Change::Initiate(None));
                self.end(id);
                self.emit(RadioEvent::Done(id, Err(scheduled(kind))));
                return;
            }
        };
        let slot = free;
        self.initiating = None;
        let interval = admitted.slot.map_or(params.interval_max(), |s| s.interval);
        let lp = LinkParams { interval, latency: params.latency(), timeout: params.timeout() };
        let slot = slot.and_then(|s| u8::try_from(s).ok());
        let already = self.links.iter().flatten().any(|l| l.peer == Peer::Sensor(i));
        let Some(h) = self.new_link(LeConnRole::Central, Peer::Sensor(i), lp, slot) else { return };
        self.end(id);
        let s = self.sensors[i].sensor;
        self.emit(RadioEvent::LinkUp { link: h, role: LeConnRole::Central, peer, params: Some(lp) });
        let iv = interval_ms(lp);
        if already || self.rng.chance(s.not_established_permille) {
            self.after(ms(iv * u32::try_from(ESTABLISH_EVENTS).unwrap_or(6)), Do::Lost(h, Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT));
            return;
        }
        let dl = ms(self.rng.range(90, 110).max(iv * 2));
        self.after(dl, Do::Emit(data_length(h, SENSOR_SENDS)));
        if let Some((after, _)) = s.asks {
            self.after(after, Do::SensorAsks(h));
        }
        if let Some(after) = s.hangs_up_after {
            self.after(after, Do::Lost(h, Reason::REMOTE_USER_TERMINATED_CONN));
        }
    }

    fn try_sensor_connect(&mut self) {
        let Some((id, peer, _)) = self.initiating else { return };
        let Some(i) = self.sensors.iter().position(|s| s.sensor.addr == peer && s.on_since.is_some()) else { return };
        let every = self.sensors[i].sensor.adv_every.0;
        let at = self.rng.range(1, every.max(1));
        self.after(ms(at), Do::SensorConnects(i, id));
    }

    fn reading(&mut self, l: ConnHandle) {
        let Some(link) = self.link(l) else { return };
        let Peer::Sensor(i) = link.peer else { return };
        if !link.subscribed {
            return;
        }
        let s = self.sensors[i];
        if s.on_since.is_none() {
            return;
        }
        if self.rng.chance(u16::from(s.sensor.delivers_percent) * 10) {
            let data = Bytes::new(&[0x06, s.sensor.value]).unwrap_or(Bytes::EMPTY);
            self.emit(RadioEvent::Notification { link: l, att: AttRef(0x12), data });
        }
        self.after(s.sensor.reading_every, Do::Reading(l));
    }

    fn report(&mut self, gen: u64) {
        if gen != self.scan_gen || self.acts.get().scanning.is_none() {
            return;
        }
        let on: Vec<Sensor> = self.sensors.iter().filter(|s| s.on_since.is_some()).map(|s| s.sensor).collect();
        for s in on {
            let data = Bytes::new(&[0x03, 0x03, 0x0D, 0x18]).unwrap_or(Bytes::EMPTY);
            self.emit(RadioEvent::Report(AdvReport { peer: s.addr, rssi: -60, connectable: true, scan_response: false, data }));
        }
        let every = self.advertising().map_or(500, |a| u32::try_from(adv_period(&a) / 1_000_000).unwrap_or(1_000));
        self.after(ms(every), Do::Report(gen));
    }

    fn link_down(&mut self, l: ConnHandle, reason: Reason) {
        let Some(i) = self.links.iter().position(|k| k.is_some_and(|k| k.handle == l)) else { return };
        let Some(link) = self.links[i].take() else { return };
        if let Some(slot) = link.slot {
            self.settle(Change::Close { slot });
        }
        if link.role == LeConnRole::Peripheral {
            self.settle(Change::PeripheralDown);
        }
        let ended: Vec<OpId> = self.ops.iter().filter(|p| p.op.link() == Some(l)).map(|p| p.id).collect();
        let disconnect = self.pending(OpKind::Disconnect, l);
        for id in ended {
            self.end(id);
            if Some(id) != disconnect {
                self.emit(RadioEvent::Done(id, Err(refusal(BleStatus::UNKNOWN_CONNECTION_ID))));
            }
        }
        if let Peer::Phone(p) = link.peer {
            let p = &mut self.phones[p];
            p.link = None;
            // Its pairing never completed.
            if p.phone.keys == Keys::Bonded && p.bond != Some(p.phone.irk) {
                p.phone.keys = Keys::None;
            }
        }
        self.notes.push((self.now, Note::LinkDown { link: l, reason }));
        self.emit(RadioEvent::LinkDown { link: l, reason });
        if let Peer::Phone(p) = link.peer {
            self.try_phone(p);
        }
    }

    // --- Plumbing ---

    fn new_link(&mut self, role: LeConnRole, peer: Peer, params: LinkParams, slot: Option<u8>) -> Option<ConnHandle> {
        let free = self.links.iter().position(Option::is_none)?;
        let handle = ConnHandle::new(self.next_handle);
        self.next_handle = if self.next_handle >= 0x0EFF { 0x0801 } else { self.next_handle + 1 };
        self.links[free] = Some(Link {
            handle,
            role,
            peer,
            params,
            slot,
            encrypted: false,
            encrypting: false,
            doomed: false,
            updating: None,
            asking: None,
            unanswered: false,
            peer_update_until: None,
            granting: 0,
            grant_until: None,
            back: None,
            granted: false,
            subscribed: false,
            console: false,
            pairing: false,
            new_keys: false,
        });
        Some(handle)
    }

    /// `change`, which the air has already made, applied to the scheduler's state.
    fn settle(&mut self, change: Change) {
        if let Err(kind) = self.acts.apply(change) {
            panic!("the scheduler's state refused {change:?} ({kind:?}) at {:?}: {:?}", self.now, self.acts.get());
        }
    }

    /// The scheduler's state holds the links on air and the initiation.
    fn audit(&self) {
        let acts = self.acts.get();
        let on_air = |role| self.links.iter().flatten().filter(|l| l.role == role).count();
        let slotted = self.links.iter().flatten().filter_map(|l| l.slot).all(|s| acts.central.get(usize::from(s)).is_some_and(Option::is_some));
        assert!(
            on_air(LeConnRole::Central) == acts.centrals()
                && on_air(LeConnRole::Peripheral) == usize::from(acts.peripheral)
                && slotted
                && self.initiating.is_some() == acts.initiating.is_some(),
            "the scheduler's state has lost the air at {:?}: {acts:?}",
            self.now
        );
    }

    fn link(&self, l: ConnHandle) -> Option<Link> {
        self.links.iter().flatten().find(|k| k.handle == l).copied()
    }

    fn link_mut(&mut self, l: ConnHandle) -> Option<&mut Link> {
        self.links.iter_mut().flatten().find(|k| k.handle == l)
    }

    fn peer_addr(&self, p: Peer) -> PeerAddr {
        match p {
            Peer::Phone(i) => self.phones[i].on_air,
            Peer::Sensor(i) => self.sensors[i].sensor.addr,
        }
    }

    fn wipe(&mut self) {
        self.next_handle = 0x0801;
        self.acts = Modelled::IDLE;
        self.links = [None; MAX_LINKS];
        self.ops.clear();
        self.agenda.clear();
        self.out.clear();
        self.initiating = None;
        self.whitelist.clear();
        self.resolving = None;
        self.scan_gen += 1;
        for p in &mut self.phones {
            p.link = None;
        }
    }

    fn emit(&mut self, e: RadioEvent) {
        if self.lose > 0 {
            self.lose -= 1;
            self.out.push_back((self.now, RadioEvent::EventsLost(Lost::Chip)));
            return;
        }
        self.out.push_back((self.now, e));
    }

    fn emit_after(&mut self, d: Millis, e: RadioEvent) {
        self.after(d, Do::Emit(e));
    }

    fn done_after(&mut self, id: OpId, d: Millis, r: Result<Outcome, Failure>) {
        self.after(d, Do::Done(id, r));
    }

    /// After a time drawn from `lo..=hi` ms.
    fn later(&mut self, lo: u32, hi: u32, what: Do) {
        let d = ms(self.rng.range(lo, hi));
        self.after(d, what);
    }

    fn after(&mut self, d: Millis, what: Do) {
        let at = self.now + d;
        self.agenda_at(at, what);
    }

    fn agenda_at(&mut self, at: Instant, what: Do) {
        self.seq += 1;
        self.agenda.push(Reverse((at, self.seq, Item(what))));
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "the trait's shape; the fake never waits")]
impl wrist_ble::Radio for Fake {
    fn capabilities(&self) -> &wrist_ble::Capabilities {
        &CAPABILITIES
    }

    fn schedule(&self) -> &dyn Schedule {
        &Scheduler
    }

    async fn start(&mut self, _: &wrist_ble::ServerTable) -> Result<ChipInfo, wrist_ble::Fault> {
        Fake::start(self);
        while let Some((_, e)) = self.advance(Instant(u64::MAX)) {
            if let RadioEvent::Ready(info) = e {
                return Ok(info);
            }
        }
        Err(wrist_ble::Fault::Silent)
    }

    async fn submit(&mut self, op: Op) -> Result<OpId, Failure> {
        Fake::submit(self, op)
    }

    /// # Panics
    ///
    /// Nothing will ever happen again: a test waiting for it would wait forever.
    async fn next(&mut self) -> RadioEvent {
        self.advance(Instant(u64::MAX)).expect("nothing left to happen").1
    }

    async fn snapshot(&mut self) -> Result<Snapshot, wrist_ble::Fault> {
        Ok(Fake::snapshot(self))
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use super::{Change, ConnParams, Fake, Instant, LeConnRole, LinkParams, Duration, Op, Peer, PhoneState, Reason, ConnHandle};
    use crate::peers::{Os, Phone};

    fn up(f: &mut Fake, role: LeConnRole, peer: Peer, slot: Option<u8>) -> ConnHandle {
        let params = LinkParams { interval: Duration::from_u16(40), latency: 0, timeout: Duration::from_u16(400) };
        f.new_link(role, peer, params, slot).unwrap()
    }

    #[test]
    fn a_state_that_differs_from_the_air_is_caught_at_the_next_operation_or_event() {
        type Lose = fn(&mut Fake);
        fn initiate(f: &mut Fake) {
            f.settle(Change::Initiate(ConnParams::new(40, 40, 0, 400, 4)));
        }
        let cases: [(&str, Lose); 4] = [
            ("a central link not held", |f| _ = up(f, LeConnRole::Central, Peer::Sensor(0), None)),
            ("a peripheral link not held", |f| _ = up(f, LeConnRole::Peripheral, Peer::Phone(0), None)),
            ("a central link held in another slot", |f| {
                initiate(f);
                f.settle(Change::Connected);
                up(f, LeConnRole::Central, Peer::Sensor(0), Some(1));
            }),
            ("an initiation not on air", initiate),
        ];
        for (case, lose) in cases {
            for next in [|f| _ = f.submit(Op::Scan(None)), |f| _ = f.advance(Instant(5_000))] as [Lose; 2] {
                let mut f = Fake::new(1);
                f.start();
                lose(&mut f);
                let e = catch_unwind(AssertUnwindSafe(|| next(&mut f))).expect_err(case);
                assert!(e.downcast_ref::<String>().is_some_and(|e| e.starts_with("the scheduler's state has lost the air")), "{case}");
            }
        }
    }

    #[test]
    #[should_panic(expected = "refused Close")]
    fn a_central_link_the_state_never_held_is_caught_as_it_goes() {
        let mut f = Fake::new(1);
        let h = up(&mut f, LeConnRole::Central, Peer::Sensor(0), Some(0));
        f.link_down(h, Reason::CONN_TIMEOUT);
    }

    #[test]
    #[should_panic(expected = "refused PeripheralDown")]
    fn a_peripheral_link_the_state_never_held_is_caught_as_it_goes() {
        let mut f = Fake::new(1);
        let phone = Phone::new(Os::Linux, 1);
        f.phones.push(PhoneState { phone, bond: None, on_air: phone.addr, wants: false, link: None, console: false });
        let h = up(&mut f, LeConnRole::Peripheral, Peer::Phone(0), None);
        f.link_down(h, Reason::CONN_TIMEOUT);
    }
}
