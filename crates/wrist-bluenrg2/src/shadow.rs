//! The Bluetooth core fed what the BlueNRG-2 driver sends and the chip answers, each of its
//! operations set beside what the driver did ([`verdict`]): taken as the driver's and answered here
//! ([`Mode::Shadow`]), or handed to the driver to carry out ([`Mode::Drive`]).

pub mod menu;
pub mod record;
pub mod trace;
pub mod verdict;

use wrist_ble::{
    AddrKind, BdAddr, BondOp, ChipInfo, ConnHandle, ConnParams, Failure, FailureKind, Fault, Instant, LeConnRole, LinkParams, LinkStatus, Lost, Op, OpId, OpKind, Outcome, PeerAddr, RadioEvent, SixDigits,
    Snapshot, MAX_LINKS,
};
use wrist_ble::policy::chip::Action;
use wrist_ble::policy::engine::{Core, Counters, Input, Omitted, Tell, CENTRAL_RECORD, PAIRING_RECORD, PHONE_RECORD};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, Want, MAX_PERIPHERALS};
use wrist_ble::policy::phone::{Ask, Security, Slot, Step, MAX_PHONES};
use wrist_ble::policy::status::{status, Status};
use wrist_ble::policy::State;
use crate::commands::{command, resolves, Carrier, Name};
use crate::events::Translator;
use crate::ops::Links;
use crate::{Scheduler, CAPABILITIES};

use crate::shadow::menu::{interval_now_ask, link, MENU};
use crate::shadow::verdict::{Act, Disagreement, Verdict};
use crate::wake::ble::Radio;

/// A driver command that is one of the core's operations, with what the comparison reads of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverOp {
    /// Interval min and max, in 0.625 ms.
    Advertise(u16, u16),
    StopAdvertising,
    /// Interval min and max in 1.25 ms, and latency.
    AskParams(u16, u16, u16),
    /// The answer to a numeric comparison.
    Confirm(bool),
    Other(OpKind),
}

impl DriverOp {
    /// The command `carrier` with `params` as the comparison reads it.
    #[must_use]
    pub fn of(carrier: Carrier, params: &[u8]) -> Self {
        let u16_at = |i: usize| params.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        match carrier {
            // Interval min and max (0.625 ms), after the advertising type where the command has one.
            Carrier::Advertise => Self::Advertise(u16_at(1), u16_at(3)),
            Carrier::AdvertiseToBonded => Self::Advertise(u16_at(0), u16_at(2)),
            // After the types and the address.
            Carrier::AdvertiseToOne => Self::Advertise(u16_at(9), u16_at(11)),
            Carrier::StopAdvertising => Self::StopAdvertising,
            // Handle, then interval min and max (1.25 ms), latency.
            Carrier::AskParams | Carrier::SetParams => Self::AskParams(u16_at(2), u16_at(4), u16_at(6)),
            // Handle, then 1 to confirm.
            Carrier::Confirm => Self::Confirm(params.get(2) == Some(&1)),
            _ => Self::Other(carrier.kind()),
        }
    }

    #[must_use]
    pub fn kind(self) -> OpKind {
        match self {
            Self::Advertise(..) | Self::StopAdvertising => OpKind::Advertise,
            Self::AskParams(..) => OpKind::UpdateParams,
            Self::Confirm(_) => OpKind::ConfirmNumeric,
            Self::Other(k) => k,
        }
    }
}

/// Whether the core's operation of `kind` waits for the reply to the command that carries it out,
/// unlike a procedure the driver gathers from later events, the answer to a peripheral's request
/// sent while another operation waits, or one no command carries.
const fn answered_by_reply(kind: OpKind) -> bool {
    match kind {
        OpKind::Advertise
        | OpKind::Scan
        | OpKind::Connect
        | OpKind::CancelConnect
        | OpKind::Disconnect
        | OpKind::UpdateParams
        | OpKind::RequestSecurity
        | OpKind::AllowRebond
        | OpKind::ConfirmNumeric
        | OpKind::Passkey
        | OpKind::Bonds => true,
        OpKind::Discover | OpKind::Read | OpKind::Write | OpKind::Subscribe | OpKind::AnswerParamRequest | OpKind::Notify | OpKind::AnswerWrite => false,
    }
}

/// The power source whose timing the phone's link takes: the cable's during a transfer.
#[must_use]
pub const fn phone_link(power: Power, transfer: bool) -> Power {
    if transfer { Power::Cable } else { power }
}

/// The chip's report that the central accepted the watch's parameter request.
fn accepted_update(packet: &[u8]) -> bool {
    matches!(bluenrg2::parse(packet), bluenrg2::Event::Vendor(bluenrg2::VendorEvent::L2capUpdateResponse { accepted: true, .. }))
}

/// Who carries out the core's operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Nobody: each is taken as the driver's command, done at once or answered as that command was
    /// ([`Shadow::replies`]).
    #[default]
    Shadow,
    /// The driver: each is handed out ([`Shadow::issue`]) and answered with the driver's own
    /// answers ([`Shadow::submitted`], [`Shadow::reported`]); every command the driver sends that
    /// is one of the core's must be the core's.
    Drive,
}

/// Why a driver's ask the core did not make is no disagreement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Excuse {
    Core(Omitted),
    /// The chip refused it busy, so it never reached the air.
    ChipBusy,
}

/// What the driver does after its bring-up, or once the chip restarted by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Up,
    /// Bring the chip up again; `failed` if the last start was told to the core as failed.
    Start { failed: bool },
    /// The core gave up on the chip for now.
    GaveUp { failed: bool },
}

/// What [`Observer::lost`] tells, in words.
pub const LOST: &str = "an answer owed to the core found no room";

/// A packet from the chip whose event the core could not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// An event it has no meaning for, by its code.
    Unknown(u16),
    Malformed,
}

impl Unread {
    /// Whether the core, told `e`, could not read the packet it came from.
    #[must_use]
    pub const fn of(e: &RadioEvent) -> Option<Self> {
        match *e {
            RadioEvent::Unknown { raw_code } => Some(Self::Unknown(raw_code)),
            RadioEvent::EventsLost(why) => match why {
                Lost::Malformed => Some(Self::Malformed),
                Lost::Chip | Lost::Driver | Lost::TooLong => None,
            },
            _ => None,
        }
    }
}

impl core::fmt::Display for Unread {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Unknown(code) => write!(f, "an event the core could not read, code 0x{code:04X}"),
            Self::Malformed => f.write_str("an event the core could not read, its packet malformed"),
        }
    }
}

/// Told what the shadow does, for a caller that keeps a record of it.
pub trait Observer {
    /// The shadow reads a record, rather than running beside the driver that drives the core: only
    /// then does it hold the core's operations for the chip's replies ([`Shadow::replies`]).
    const RECORD: bool = false;
    /// A packet from the chip, as the core is told it.
    fn event(&mut self, _at: Instant, _e: &RadioEvent) {}
    /// A packet from the chip the core could not read, outside `ble selftest`.
    fn unread(&mut self, _at: Instant, _what: Unread) {}
    /// A command of the driver's that is one of the core's operations: what it is called, and
    /// its parameters.
    fn driver(&mut self, _at: Instant, _op: DriverOp, _name: &'static str, _params: &[u8]) {}
    /// An operation the core asked for; `seeding` while it catches up with a chip already up,
    /// and then not compared.
    fn op(&mut self, _at: Instant, _op: &Op, _seeding: bool) {}
    fn chip(&mut self, _at: Instant, _action: Action) {}
    fn snapshot(&mut self, _s: &Snapshot) {}
    fn tell(&mut self, _at: Instant, _tell: Tell) {}
    /// After each of the core's steps.
    fn stepped(&mut self, _at: Instant, _state: &State) {}
    fn disagreed(&mut self, _d: Disagreement) {}
    /// A driver's ask owed nothing: the core leaves it out by one of its rules, or the chip refused it.
    fn excused(&mut self, _at: Instant, _act: Act, _why: Excuse) {}
    /// An answer the core was owed that found no room, so was never given ([`LOST`]).
    fn lost(&mut self, _at: Instant) {}
    /// One of the core's records [`kept_record`] gives, each time it changes.
    fn kept(&mut self, _at: Instant, _kind: u8, _bytes: &[u8]) {}
}

impl Observer for () {}

/// Work the core's last step left: each answer it is owed, in the order it is owed them.
#[derive(Clone, Copy)]
enum Owed {
    Submitted(OpId),
    Done(OpId),
    /// The snapshot it asked for, taken when this is reached.
    Snapshot,
    /// Its status once everything its step led to is done.
    Stepped,
}

/// Answers owed at once, a step's nesting inside the last as each operation leads to the next.
const OWED: usize = 32;

/// Ticks given in a row that leave the clock where it was, so that a core that kept asking for them
/// could not hold its caller.
const AT_ONCE: usize = 8;

/// `None` when no tick is owed by `at`, or when none is `left` of the [`AT_ONCE`] in a row that may
/// leave the clock where it was.
fn owed_tick(now: Instant, next: Option<Instant>, at: Instant, left: &mut usize) -> Option<Instant> {
    let n = next.filter(|&n| n <= at)?;
    *left = if n > now { AT_ONCE } else { left.checked_sub(1)? };
    Some(n.max(now))
}

#[allow(clippy::struct_excessive_bools, reason = "each is its own fact of the record, not a state")]
pub struct Shadow<O> {
    core: Core<'static>,
    translator: Translator,
    links: Links,
    info: ChipInfo,
    goals: Goals,
    now: Instant,
    next: Option<Instant>,
    ids: u16,
    /// Each phone's link, and whether it has been seen encrypted, which it stays until it ends.
    phones: [Option<(ConnHandle, bool)>; MAX_LINKS],
    /// The core's parameter request on air, which the central's answer ends.
    asked_update: Option<OpId>,
    /// The core's latest operation that waits for an event to end it.
    awaiting: Option<(OpId, Op)>,
    /// The core's operation that the reply to the driver's command answers, as it answers the
    /// driver's: when the core asked it, and whether the driver has sent its command.
    held: Option<(OpId, Op, Instant, bool)>,
    /// The record carries the chip's replies to the driver's operations ([`Self::replies`]).
    replied: bool,
    /// The driver's latest command the core's held operation could be, and the handle its
    /// parameters begin with.
    sent: Option<(Carrier, u16)>,
    /// The driver's latest ask for parameters.
    asked: Option<(ConnHandle, ConnParams)>,
    advertising: bool,
    /// The core is being told of a chip that was up before it was.
    seeding: bool,
    mode: Mode,
    /// The core's operation for the driver to carry out, in [`Mode::Drive`], and whether it is
    /// judged: not while seeding.
    issue: Option<(Op, bool)>,
    /// The core's operation handed out, judged as the driver carries it out ([`Self::command`]),
    /// or alone at its answer if no command came ([`Self::submitted`]): one moment for both, so
    /// a selftest or probe taking the chip, or a slow pass, cannot judge one side without the other.
    handed: Option<Act>,
    /// The core's last word on the chip, in [`Mode::Drive`].
    chip_action: Option<Action>,
    /// The core asked for a snapshot, for the driver to take in [`Mode::Drive`].
    snapshot_wanted: bool,
    /// The snapshots the core asks for are the driver's: a record showed the driver driving
    /// ([`Self::driven`]) or one of its lost reads ([`Self::lost_read`]).
    driver_snapshots: bool,
    /// Kept across a restart of the core ([`Self::directs`]).
    directs: bool,
    /// The driver's selftest has the chip ([`Self::testing`]).
    testing: bool,
    /// The selftest reset the chip, and its boot is the selftest's own.
    boot_owed: bool,
    /// What [`Observer::kept`] was last told of each record [`kept_record`] gives.
    kept: [([u8; record::KEPT], usize); KEPT_KINDS],
    verdict: Verdict,
    pub observer: O,
}

/// The records the shadow keeps as they change: the goals, the view, each phone slot's link, each
/// peripheral slot's link, and [`Core::pairing_record`]'s.
const KEPT_KINDS: usize = MAX_PHONES + MAX_PERIPHERALS + 3;

impl<O: Observer> Shadow<O> {
    /// A core told nothing yet, at the clock's start, that will want `goals` once told them.
    #[must_use]
    pub fn new(info: ChipInfo, goals: Goals, observer: O) -> Self {
        Self {
            core: Core::new(&CAPABILITIES, &Scheduler, &MENU),
            translator: Translator::new(info),
            links: Links::default(),
            info,
            goals,
            now: Instant(0),
            next: None,
            ids: 0,
            phones: [None; MAX_LINKS],
            asked_update: None,
            awaiting: None,
            held: None,
            replied: false,
            sent: None,
            asked: None,
            advertising: false,
            seeding: false,
            mode: Mode::Shadow,
            issue: None,
            handed: None,
            chip_action: None,
            snapshot_wanted: false,
            driver_snapshots: false,
            directs: true,
            testing: false,
            boot_owed: false,
            kept: [([0; record::KEPT], 0); KEPT_KINDS],
            verdict: Verdict::new(),
            observer,
        }
    }

    #[must_use]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Who carries out the core's operations from the radio's next start; refused, false, while the
    /// radio is wanted on, since operations of the other mode may be in flight.
    pub fn set_mode(&mut self, mode: Mode) -> bool {
        if self.goals.radio_on {
            return false;
        }
        self.mode = mode;
        self.issue = None;
        self.handed = None;
        self.chip_action = None;
        self.snapshot_wanted = false;
        // What the shadow answers for, which a driven core never leaves.
        self.asked_update = None;
        self.awaiting = None;
        self.held = None;
        self.asked = None;
        true
    }

    /// The operation the core asked for, for the driver to carry out and answer with
    /// [`Self::submitted`]; the core asks for no other until then. None while the bonds are due a
    /// read ([`Self::bonds_due`]), which may change it.
    pub fn issue(&mut self) -> Option<Op> {
        if self.bonds_due() {
            return None;
        }
        let (op, judged) = self.issue.take()?;
        self.handed = Act::of_core(&op).filter(|_| judged);
        Some(op)
    }

    /// Whether an operation waits for [`Self::issue`].
    #[must_use]
    pub fn issuing(&self) -> bool {
        self.issue.is_some()
    }

    /// What the core last asked of the chip: a start, or to hold it in reset.
    pub fn chip_action(&mut self) -> Option<Action> {
        self.chip_action.take()
    }

    /// Whether [`Self::chip_action`] has an action waiting.
    #[must_use]
    pub fn chip_acting(&self) -> bool {
        self.chip_action.is_some()
    }

    /// Whether the core asked for a snapshot, in [`Mode::Drive`], that [`Self::take_snapshot`]
    /// has yet to take.
    #[must_use]
    pub fn snapshot_wanted(&self) -> bool {
        self.snapshot_wanted
    }

    /// Whether the core asked for a snapshot, for the driver to take now and answer with
    /// [`Self::snapshotted`]; one asked for meanwhile is wanted again.
    pub fn take_snapshot(&mut self) -> bool {
        core::mem::take(&mut self.snapshot_wanted)
    }

    /// The driver's snapshot, holding every event handed out before it.
    pub fn snapshotted(&mut self, at: Instant, r: Result<Snapshot, Fault>) {
        self.advance(at);
        if let Ok(s) = &r {
            self.observer.snapshot(s);
            self.links.resynced(&s.links);
        }
        self.feed(Input::Snapshot(r));
    }

    /// The driver's answer to the operation [`Self::issue`] handed out.
    pub fn submitted(&mut self, at: Instant, r: Result<OpId, Failure>) {
        self.advance(at);
        if let Some(act) = self.handed.take().filter(|_| !self.testing) {
            let Self { verdict, observer, .. } = self;
            verdict.core(self.now.0, act, &mut |d| observer.disagreed(d));
        }
        self.feed(Input::Submitted(r));
    }

    /// The record carries the chip's reply to each of the driver's operations, which then answers
    /// the core's as it answered the driver's; without, each is taken at once.
    pub fn replies(&mut self) {
        self.replied = true;
    }

    /// See [`Core::directs`].
    pub fn directs(&mut self, on: bool) {
        self.directs = on;
        self.core.directs(on);
    }

    /// Whether the driver of a record drove the core from its last start, so that the snapshots
    /// the core asks for are the driver's, taken as [`Self::snapshot_wanted`] and given by
    /// [`Self::snapshotted`].
    pub fn driven(&mut self, yes: bool) {
        self.driver_snapshots = yes;
    }

    /// A lost read of the driver's that a record shows a driven core was told, in either mode, so
    /// the driver drove it ([`Self::driven`]).
    pub fn lost_read(&mut self, at: Instant) {
        self.advance(at);
        self.driver_snapshots = true;
        let e = RadioEvent::EventsLost(Lost::Driver);
        self.links.saw(&e);
        self.observer.event(self.now, &e);
        self.feed(Input::Radio(e));
    }

    /// What the driver itself reports, an operation's end or packets it dropped, taken in
    /// [`Mode::Drive`] only, as the shadow's own operations have ids of their own.
    pub fn reported(&mut self, at: Instant, e: RadioEvent) {
        if let (Mode::Drive, false, RadioEvent::Done(..) | RadioEvent::EventsLost(_)) = (self.mode, self.testing, e) {
            self.advance(at);
            self.observer.event(self.now, &e);
            self.feed(Input::Radio(e));
        }
    }

    #[must_use]
    pub fn counters(&self) -> &Counters {
        &self.core.counters
    }

    #[must_use]
    pub fn core_tally(&self) -> wrist_ble::policy::tally::Tally {
        self.core.tally
    }

    #[must_use]
    pub fn now(&self) -> Instant {
        self.now
    }

    /// When [`Self::advance`] next has work: a tick the core is owed, or an action to judge.
    #[must_use]
    pub fn next(&self) -> Option<Instant> {
        [self.next, self.verdict.next().map(Instant)].into_iter().flatten().min()
    }

    #[must_use]
    pub fn state(&self) -> &State {
        &self.core.state
    }

    /// The core's status at `at`, since [`Self::now`] stands still while nothing happens.
    #[must_use]
    pub fn status(&self, at: Instant) -> Status {
        status(self.state(), self.now.max(at))
    }

    /// Whether advertising takes turns at `at` ([`Core::takes_turns`]).
    #[must_use]
    pub fn takes_turns(&self, at: Instant) -> bool {
        self.core.takes_turns(self.now.max(at))
    }

    /// The core's operations in flight: the one holding the radio, then those that went out past it.
    pub fn core_in_flight(&self) -> impl Iterator<Item = &wrist_ble::policy::plan::Pending> {
        self.core.pending().into_iter().chain(self.core.passed())
    }

    #[must_use]
    pub fn goals(&self) -> Goals {
        self.goals
    }

    /// The ticks owed by `at`, then the clock at `at`, judging what can no longer agree.
    pub fn advance(&mut self, at: Instant) {
        let mut left = AT_ONCE;
        while let Some(n) = owed_tick(self.now, self.next, at, &mut left) {
            self.now = n;
            self.next = None;
            self.feed(Input::Tick);
        }
        self.now = Instant(self.now.0.max(at.0));
        if self.held().is_some_and(|(_, _, asked, _)| self.now.0 > asked.0 + crate::shadow::verdict::NEAR) {
            self.pass_over();
        }
        let Self { verdict, observer, .. } = self;
        verdict.advance(self.now.0, &mut |d| observer.disagreed(d));
    }

    /// Everything still waiting for the other side judged, as at the end of a record.
    pub fn finish(&mut self) {
        let Self { verdict, observer, .. } = self;
        verdict.finish(&mut |d| observer.disagreed(d));
    }

    /// What the core works toward from `at`.
    pub fn set_goals(&mut self, at: Instant, goals: Goals) {
        self.advance(at);
        self.goals = goals;
        self.feed(Input::Goals(goals));
    }

    /// `ble on` or `ble off`.
    pub fn radio(&mut self, at: Instant, on: bool) {
        self.set_goals(at, Goals { radio_on: on, ..self.goals });
    }

    /// The timing the power source asks for, and a transfer the cable's for the phone's link.
    pub fn timing(&mut self, at: Instant, power: Power, transfer: bool) {
        let link = phone_link(power, transfer);
        if (power, link) == (self.goals.power, self.goals.phone.link) {
            return;
        }
        self.set_goals(at, Goals { power, phone: PhoneGoal { link, ..self.goals.phone }, ..self.goals });
    }

    /// `ble interval now <min> <max>`, in 1.25 ms, as the core's [`Input::IntervalNow`], and the
    /// rule that keeps the core from asking it, if one does.
    pub fn interval_now(&mut self, at: Instant, min: u16, max: u16) -> Option<Omitted> {
        self.advance(at);
        let ask = interval_now_ask(min, max)?;
        self.feed(Input::IntervalNow(ask));
        self.core.omits_ask(self.state().phones.first()?.link, &ask)
    }

    /// What the core wants of the phone link held longest.
    #[must_use]
    pub fn phone_want(&self) -> Option<ConnParams> {
        self.core.phone_want(self.state().phones.first()?.link)
    }

    /// The slot `link` holds as a phone's, or left at the chip's last event ([`Core::phone_slot`]).
    #[must_use]
    pub fn phone_slot(&self, link: ConnHandle) -> Option<Slot> {
        self.core.phone_slot(link)
    }

    /// The parameters of the phone's link `link` as the core holds them.
    #[must_use]
    pub fn phone_params(&self, link: ConnHandle) -> Option<LinkParams> {
        self.core.phone_params(link)
    }

    /// The user's answer to the comparison of `value`; whether a pairing asked it.
    pub fn answer(&mut self, at: Instant, value: SixDigits, yes: bool) -> bool {
        self.advance(at);
        let asked = self.state().phones.links().any(|l| l.ask() == Some(Ask::Compare(value)));
        self.feed(Input::Answer(value, yes));
        asked
    }

    /// The driver's passkey for `link`; whether its pairing wanted it.
    pub fn passkey(&mut self, at: Instant, link: ConnHandle, key: SixDigits) -> bool {
        self.advance(at);
        let wanted = self.state().phones.held(link).is_some_and(|l| matches!(l.security, Security::Pairing { step: Step::PasskeyWanted, .. }));
        self.feed(Input::Passkey(link, key));
        wanted
    }

    /// The driver will not let `link`'s pairing bond.
    pub fn refuse_pairing(&mut self, at: Instant, link: ConnHandle) {
        self.advance(at);
        self.feed(Input::RefusePairing(link));
    }

    /// The wearer opens pairing to centrals with no bond, or closes it.
    pub fn pairing(&mut self, at: Instant, open: bool) {
        self.advance(at);
        self.feed(Input::Pairing(open));
    }

    /// The bonds as a record left them ([`record::BONDS`]), for the core to act on at its next
    /// input.
    pub fn resume_bonds(&mut self, kept: Option<u8>) {
        self.core.resume_bonds(kept);
    }

    /// The core's pairing record ([`record::PAIRING`]) taken back; whether it could be read.
    pub fn resume_pairing(&mut self, at: Instant, bytes: &[u8]) -> bool {
        self.advance(at);
        let read = self.core.resume_pairing(bytes);
        if read {
            self.feed(Input::Tick);
        }
        read
    }

    /// How many bonds the chip keeps, as the driver read them otherwise than it last did.
    pub fn bonds(&mut self, at: Instant, kept: u8) {
        self.advance(at);
        self.feed(Input::Bonds { kept });
    }

    /// The driver's read of the bonds failed.
    pub fn bonds_unread(&mut self, at: Instant) {
        self.advance(at);
        self.feed(Input::BondsUnread);
    }

    /// Whether the driver should read the bonds now ([`Core::bonds_due`]).
    #[must_use]
    pub fn bonds_due(&self) -> bool {
        self.core.bonds_due(self.now)
    }

    /// The driver's bring-up stopped short of the chip being up.
    pub fn start_failed(&mut self, at: Instant) {
        self.advance(at);
        self.feed(Input::StartFailed);
    }

    /// The user asked for the radio again after the core gave up on the chip.
    pub fn retry_radio(&mut self, at: Instant) {
        self.advance(at);
        self.feed(Input::RetryRadio);
    }

    /// Wants `want` in `slot` from `at`. One whose search had already stopped is tried again at `at`,
    /// after `retried` records that.
    pub fn choose(&mut self, at: Instant, slot: usize, want: Option<Want>, retried: impl FnOnce(Instant)) {
        let mut goals = self.goals;
        goals.peripherals[slot] = want;
        self.set_goals(at, goals);
        if self.stopped(slot) {
            retried(at);
            let _ = self.retry(at, slot);
        }
    }

    /// The user asked to try the stopped peripheral in `slot` again, answered once the clock is at
    /// `at`: whether the core took it.
    #[must_use]
    pub fn retry(&mut self, at: Instant, slot: usize) -> bool {
        self.advance(at);
        let stopped = self.stopped(slot);
        if stopped {
            self.feed(Input::Retry(slot));
        }
        stopped
    }

    /// Whether the search for the peripheral in `slot` has stopped as of the last step, so a retry
    /// would act.
    fn stopped(&self, slot: usize) -> bool {
        self.state().peers.get(slot).copied().flatten().is_some_and(|p| p.machine.stage.stopped().is_some())
    }

    /// What the planner last asked the radio for.
    #[must_use]
    pub fn target(&self) -> &wrist_ble::policy::plan::Target {
        self.core.target()
    }

    /// When the core, having given up on the chip, tries it again by itself.
    #[must_use]
    pub fn retry_at(&self) -> Option<Instant> {
        match self.core.state.chip.state {
            wrist_ble::policy::chip::Chip::Fault { retry_at, .. } => Some(retry_at),
            _ => None,
        }
    }

    /// A hang-up the operator asked for (`ble disconnect`, `ble forget`), which the core has no
    /// goal for.
    pub fn operator_disconnect(&mut self, at: Instant) {
        self.advance(at);
        let Self { verdict, observer, .. } = self;
        verdict.operator(self.now.0, &mut |d| observer.disagreed(d));
    }

    /// The core's start answered at once by the chip's ready, for a record that began with the
    /// chip already up; whether the core was starting it.
    pub fn seed(&mut self) -> bool {
        let Some(id) = self.core.state.chip.starting() else { return false };
        self.seeding = true;
        self.feed(Input::Started(id, Ok(self.info)));
        self.seeding = false;
        true
    }


    /// A dump that lost records before `at` opens with the watch's core's `view` of the chip, its
    /// record of each phone slot's link ([`Core::phone_record`]), in slot order, of each
    /// peripheral's ([`Core::central_record`]) and of its pairing ([`Core::pairing_record`])
    /// if the dump holds one: the core is caught up to them, its operations then not compared.
    pub fn caught_up<'b>(&mut self, at: Instant, view: Snapshot, phones: impl IntoIterator<Item = &'b [u8]>, centrals: impl IntoIterator<Item = &'b [u8]>, pairing: Option<&[u8]>) {
        self.advance(at);
        self.verdict.lost(at.0);
        self.seeding = true;
        self.links.resynced(&view.links);
        self.translator.resynced(&view.links);
        // Before the view, which shows their links without their peers.
        for (i, c) in centrals.into_iter().enumerate() {
            self.core.resume_central(self.now, i, c);
        }
        self.feed(Input::Snapshot(Ok(view)));
        // After the view, which takes the whitelist as needing making again.
        let mut resumed = pairing.is_some_and(|p| self.core.resume_pairing(p));
        for (slot, phone) in Slot::ALL.into_iter().zip(phones) {
            resumed |= self.core.resume_phone(slot, phone, interval_now_ask);
        }
        if resumed {
            self.feed(Input::Tick);
        }
        self.seeding = false;
    }

    /// The clock at `at` with the ticks owed before it dropped, for a record whose earlier lines
    /// have no time of their own; the next input sets the core's next tick again.
    pub fn jump(&mut self, at: Instant) {
        self.now = Instant(self.now.0.max(at.0));
        self.next = None;
        let Self { verdict, observer, .. } = self;
        verdict.advance(self.now.0, &mut |d| observer.disagreed(d));
    }

    /// The watch reset: the core and its chip start again from nothing, at `at` or later.
    pub fn restart(&mut self, at: Instant) {
        self.jump(at);
        self.core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
        self.core.directs(self.directs);
        self.translator = Translator::new(self.info);
        self.phones = [None; MAX_LINKS];
        self.asked_update = None;
        self.awaiting = None;
        self.held = None;
        self.sent = None;
        self.asked = None;
        self.advertising = false;
        self.issue = None;
        self.handed = None;
        self.chip_action = None;
        self.snapshot_wanted = false;
        self.driver_snapshots = false;
        self.testing = false;
        self.boot_owed = false;
        self.kept = [([0; record::KEPT], 0); KEPT_KINDS];
    }

    /// The driver reset the chip: while a selftest has it, the boot that follows is the selftest's.
    pub fn resetting(&mut self) {
        self.boot_owed = self.testing;
    }

    /// Whether the driver's selftest or a probe has the chip.
    #[must_use]
    pub fn testing_now(&self) -> bool {
        self.testing
    }

    /// The driver's selftest or a probe takes the chip at `at`, its commands then compared with
    /// nothing and only links told to the core, or gives it back with a lost read.
    pub fn testing(&mut self, at: Instant, on: bool) {
        self.advance(at);
        self.testing = on;
        self.boot_owed = false;
        self.sent = None;
        // A chip restarting by itself meanwhile is being started again, which a snapshot would only fail.
        if !on && self.core.state.chip.starting().is_none() {
            self.lost_read(at);
        }
    }

    /// A command the driver sent the chip.
    pub fn command(&mut self, at: Instant, code: u16, params: &[u8]) {
        self.advance(at);
        if self.testing {
            return;
        }
        let u16_at = |i: usize| params.get(i..i + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]));
        let Some(carrier) = Carrier::of(code, params) else {
            self.sent = None;
            return;
        };
        let kind = carrier.kind();
        // A command no operation waits on answers none that does.
        self.sent = answered_by_reply(kind).then_some((carrier, u16_at(0)));
        // The driver went on without the core's operation, or with no reply recorded to its
        // command.
        let other = |op: Op| match op {
            Op::Advertise(Some(_)) => command(&op, Name::NONE, |_| None, None).is_none_or(|c| c.opcode != code || DriverOp::of(carrier, c.params()) != DriverOp::of(carrier, params)),
            _ => op.kind() != kind,
        };
        if self.sent.is_some() && self.held().is_some_and(|(_, op, _, sent)| sent || other(op)) {
            self.pass_over();
        }
        let handle = u16_at(0);
        if let Some(held) = self.held.as_mut().filter(|(_, op, ..)| O::RECORD && op.kind() == kind && op.link().is_none_or(|l| l.raw() == handle)) {
            held.3 = true;
            self.links.sending();
        }
        let op = DriverOp::of(carrier, params);
        if self.mode == Mode::Drive {
            if let Some(act) = Act::of_driver(op) {
                let Self { verdict, observer, handed, .. } = self;
                if let Some(core) = handed.take_if(|h| *h == act) {
                    verdict.core(self.now.0, core, &mut |d| observer.disagreed(d));
                }
                verdict.driver(self.now.0, act, &mut |d| observer.disagreed(d));
            }
            self.observer.driver(self.now, op, carrier.name(), params);
            return;
        }
        // An ask the menu never makes is taken as the console's `ble interval now`, over USB or
        // over the air.
        if let (DriverOp::AskParams(min, max, latency), Carrier::AskParams) = (op, carrier) {
            let menu = MENU.phone.iter().any(|c| (c.params.interval_min().as_u16(), c.params.interval_max().as_u16(), c.params.latency()) == (min, max, latency));
            if let Some(ask) = interval_now_ask(min, max).filter(|_| !menu) {
                self.feed(Input::IntervalNow(ask));
            }
        }
        let ask = match op {
            // The timeout (10 ms) follows the latency.
            DriverOp::AskParams(min, max, latency) => link(min, max, latency, u16_at(8)),
            _ => None,
        };
        self.asked = bluenrg2::conn_handle(u16_at(0)).zip(ask);
        let excuse = self.asked.and_then(|(link, a)| self.core.omits_ask(link, &a));
        if let Some(act) = Act::of_driver(op) {
            let Self { verdict, observer, .. } = self;
            match excuse {
                Some(why) => {
                    observer.excused(self.now, act, Excuse::Core(why));
                    verdict.excused(self.now.0, act, &mut |d| observer.disagreed(d));
                }
                None => verdict.driver(self.now.0, act, &mut |d| observer.disagreed(d)),
            }
        }
        self.observer.driver(self.now, op, carrier.name(), params);
        match op {
            DriverOp::Advertise(..) => self.advertising = true,
            DriverOp::StopAdvertising => self.advertising = false,
            _ => {}
        }
    }

    /// A packet from the chip; a boot among them is one nobody asked for.
    pub fn event(&mut self, at: Instant, packet: &[u8]) {
        self.packet(at, packet, false);
    }

    /// The boot the driver's reset asked for, which answers the core's start.
    pub fn boot(&mut self, at: Instant, packet: &[u8]) {
        self.packet(at, packet, true);
    }

    /// After the driver's bring-up, `stopped_short` if it never had the chip up, and `restarted` if
    /// the chip booted unasked since: a start that failed is told to the core once, unless the
    /// core already asked for another, and the core says what the driver does next.
    pub fn recover(&mut self, at: Instant, stopped_short: bool, restarted: bool) -> Recovery {
        let failed = (stopped_short || (restarted && self.core.state.chip.starting().is_some())) && !self.chip_acting();
        if failed {
            self.start_failed(at);
        } else if !stopped_short && !restarted {
            return Recovery::Up;
        }
        let _ = self.chip_action();
        if Radio::of(self.state()) == Radio::Failed { Recovery::GaveUp { failed } } else { Recovery::Start { failed } }
    }

    fn packet(&mut self, at: Instant, packet: &[u8], asked: bool) {
        self.advance(at);
        if !self.testing {
            self.reply(packet);
        }
        if accepted_update(packet) {
            if let Some(id) = self.asked_update.take() {
                self.feed(Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
            }
        }
        let e = self.translator.event(packet);
        // An initiation that failed on its own ends a shadowed core's; a cancelled one is its
        // cancel's to end, and a driven core's is the driver's to report.
        let ended = self.translator.aside().connect_ended.filter(|&s| self.mode == Mode::Shadow && !s.is_success() && s != bluenrg2::BleStatus::UNKNOWN_CONNECTION_ID);
        if let Some(status) = ended {
            let connect = self.core_in_flight().find(|p| p.op.kind() == OpKind::Connect).map(|p| (p.id, p.op));
            if let Some((id, op)) = connect {
                self.feed(Input::Radio(RadioEvent::Done(id, Err(self.links.refused(&op, status)))));
            }
        }
        let Some(e) = e else { return };
        self.links.saw(&e);
        if matches!(e, RadioEvent::Ready(_) | RadioEvent::ChipReset(_)) && core::mem::take(&mut self.boot_owed) {
            return;
        }
        if self.testing && matches!(e, RadioEvent::Unknown { .. } | RadioEvent::EventsLost(_)) {
            return;
        }
        if let Some(what) = Unread::of(&e) {
            self.observer.unread(self.now, what);
        }
        match e {
            RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, .. } => {
                self.phones.iter_mut().filter(|p| p.is_some_and(|(l, _)| l == link)).for_each(|p| *p = None);
                if let Some(free) = self.phones.iter_mut().find(|p| p.is_none()) {
                    *free = Some((link, false));
                }
                self.advertising = false;
            }
            RadioEvent::LinkDown { link, .. } => self.phones.iter_mut().filter(|p| p.is_some_and(|(l, _)| l == link)).for_each(|p| *p = None),
            RadioEvent::Encryption { link, on: Ok(true) } => self.phones.iter_mut().flatten().filter(|(l, _)| *l == link).for_each(|(_, encrypted)| *encrypted = true),
            RadioEvent::Ready(_) => {
                self.phones = [None; MAX_LINKS];
                self.advertising = false;
            }
            _ => {}
        }
        self.observer.event(self.now, &e);
        // The boot the driver's reset asked for answers the core's start as `Radio::start` would;
        // one nobody asked for stops that start, which `recover` tells the core.
        match (e, self.core.state.chip.starting()) {
            (RadioEvent::Ready(info), Some(id)) if asked => self.feed(Input::Started(id, Ok(info))),
            (RadioEvent::Ready(_) | RadioEvent::ChipReset(_), Some(_)) if !asked => {}
            _ => self.feed(Input::Radio(e)),
        }
    }

    /// The core's operation held for the chip's reply, only ever where the shadow reads a record.
    fn held(&self) -> Option<(OpId, Op, Instant, bool)> {
        self.held.filter(|_| O::RECORD)
    }

    /// The driver of a record went on without the core's held operation: withdrawn if out of date,
    /// as a driven core's is, else taken as sent.
    fn pass_over(&mut self) {
        match self.held {
            Some((_, op, _, false)) if self.core.withdraw() => {
                self.held = None;
                if let Some(act) = Act::of_core(&op) {
                    self.verdict.withdrawn(act);
                }
                self.feed(Input::Tick);
            }
            _ => self.release(Ok(())),
        }
    }

    /// The core's held operation answered: accepted, then done unless an event still to come ends
    /// it, or refused.
    fn release(&mut self, r: Result<(), Failure>) {
        let Some((id, op, ..)) = self.held.take() else { return };
        let Err(f) = r else {
            let end = self.links.taken(&op);
            if end.is_none() {
                self.awaiting = Some((id, op));
            }
            self.feed(Input::Submitted(Ok(id)));
            if let Some(end) = end {
                self.feed(Input::Radio(RadioEvent::Done(id, end)));
            }
            return;
        };
        self.feed(Input::Submitted(Err(f)));
    }

    /// The chip's reply to the driver's command, read as the driver reads it: the answer to the
    /// core's held operation of the same kind, or a refusal given to the core as its own answer
    /// where the core waits on the same operation and its link has not gone.
    fn reply(&mut self, packet: &[u8]) {
        let (bluenrg2::Event::CommandStatus { cmd_opcode, status, .. } | bluenrg2::Event::CommandComplete { cmd_opcode, status: Some(status), .. }) =
            bluenrg2::parse(packet)
        else {
            return;
        };
        // Refused any of its commands, the driver sends no more of them.
        if let Some((_, op @ Op::Bonds(BondOp::Resolve), ..)) = self.held().filter(|_| resolves(cmd_opcode) && !status.is_success()) {
            return self.release(Err(self.links.refused(&op, status)));
        }
        let Some((kind, handle)) = self.sent.filter(|(c, _)| c.opcode().0 == cmd_opcode).map(|(c, h)| (c.kind(), h)) else {
            // Another command's reply past the held operation's, which went unrecorded: taken.
            if self.held().is_some_and(|(.., sent)| sent) {
                self.release(Ok(()));
            }
            return;
        };
        if let Some((_, op, _, true)) = self.held().filter(|(_, op, ..)| op.kind() == kind) {
            let r = if status.is_success() { Ok(()) } else { Err(self.links.refused(&op, status)) };
            return self.release(r);
        }
        if status.is_success() {
            return;
        }
        if let Some((link, ask)) = self.asked.filter(|_| kind == OpKind::UpdateParams) {
            let op = Op::UpdateParams(link, ask);
            if self.links.refused(&op, status).kind == FailureKind::Busy {
                if let Some(act) = Act::of_core(&op) {
                    self.verdict.refused_busy(act);
                    self.observer.excused(self.now, act, Excuse::ChipBusy);
                }
            }
        }
        let Some((id, op)) = self.awaiting.filter(|(_, op)| op.kind() == kind && op.link().is_none_or(|l| l.raw() == handle)) else { return };
        self.awaiting = None;
        if !op.link().is_some_and(|l| self.links.down(l)) {
            self.feed(Input::Radio(RadioEvent::Done(id, Err(self.links.refused(&op, status)))));
        }
    }

    /// `input` to the core, which decides again if that leaves the operation waiting for
    /// [`Self::issue`] out of date.
    fn feed(&mut self, input: Input) {
        self.steps(input);
        if self.issue.is_some() && self.core.withdraw() {
            self.issue = None;
            self.steps(Input::Tick);
        }
        self.keep();
    }

    /// One step of the core, then each answer it is owed, depth first, as if each were fed
    /// where it was owed.
    fn steps(&mut self, input: Input) {
        let mut owed = [Owed::Stepped; OWED];
        let mut len = self.step(input, &mut owed, 0);
        while let Some(top) = len.checked_sub(1) {
            len = top;
            let input = match owed[top] {
                Owed::Submitted(id) => Input::Submitted(Ok(id)),
                Owed::Done(id) => Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))),
                Owed::Snapshot if self.mode == Mode::Drive || self.driver_snapshots => {
                    self.snapshot_wanted = true;
                    continue;
                }
                Owed::Snapshot => {
                    let s = self.snapshot();
                    self.observer.snapshot(&s);
                    Input::Snapshot(Ok(s))
                }
                Owed::Stepped => {
                    self.observer.stepped(self.now, &self.core.state);
                    continue;
                }
            };
            len = self.step(input, &mut owed, len);
        }
    }

    /// Each of the core's records that has changed, told to the observer.
    fn keep(&mut self) {
        for (i, (kept, len)) in self.kept.iter_mut().enumerate() {
            let mut bytes = [0; CENTRAL_RECORD];
            let (kind, n) = kept_record(&self.core, &self.goals, i, &mut bytes);
            let n = n.min(record::KEPT);
            if kept[..*len] != bytes[..n] {
                kept.copy_from_slice(&bytes[..record::KEPT]);
                *len = n;
                self.observer.kept(self.now, kind, &bytes[..n]);
            }
        }
    }

    /// The core's step, what it is owed for it pushed on `owed[..len]`; the new length.
    fn step(&mut self, input: Input, owed: &mut [Owed; OWED], len: usize) -> usize {
        let out = self.core.step(self.now, input);
        self.next = out.next;
        for t in out.tell.into_iter().flatten() {
            self.observer.tell(self.now, t);
        }
        if let Some(a) = out.chip {
            self.observer.chip(self.now, a);
            if self.mode == Mode::Drive {
                self.chip_action = Some(a);
            }
        }
        let mut answers = [Some(Owed::Stepped), out.snapshot.then_some(Owed::Snapshot), None, None];
        if let Some(op) = out.op {
            self.observer.op(self.now, &op, self.seeding);
            // A driven operation is judged where it is carried out; a shadowed one here, but not
            // while a selftest or probe has the chip, whose commands are compared with nothing.
            if let (Mode::Shadow, false, false, Some(act)) = (self.mode, self.seeding, self.testing, Act::of_core(&op)) {
                let Self { verdict, observer, .. } = self;
                verdict.core(self.now.0, act, &mut |d| observer.disagreed(d));
            }
            if self.mode == Mode::Drive {
                self.issue = Some((op, !self.seeding));
                return self.owe(&mut answers, owed, len);
            }
            self.ids = self.ids.wrapping_add(1);
            let id = OpId(self.ids);
            if op.kind() == OpKind::UpdateParams {
                self.asked_update = Some(id);
            }
            if O::RECORD && self.replied && !self.seeding && answered_by_reply(op.kind()) {
                self.links.sending();
                self.held = Some((id, op, self.now, false));
                return self.owe(&mut answers, owed, len);
            }
            if op.kind().ends_with_event() {
                self.awaiting = Some((id, op));
            }
            answers[2] = (!op.kind().ends_with_event()).then_some(Owed::Done(id));
            answers[3] = Some(Owed::Submitted(id));
        }
        self.owe(&mut answers, owed, len)
    }

    /// `answers` pushed on `owed[..len]` in reverse, so taken in the order owed, `Stepped` after
    /// everything the step led to; the new length.
    fn owe(&mut self, answers: &mut [Option<Owed>; 4], owed: &mut [Owed; OWED], mut len: usize) -> usize {
        for a in answers.iter_mut().filter_map(Option::take) {
            if let Some(slot) = owed.get_mut(len) {
                *slot = a;
                len += 1;
            } else {
                self.observer.lost(self.now);
            }
        }
        len
    }

    /// The chip as the driver's commands and the chip's events have left it, each phone's link
    /// encrypted once seen so and otherwise unknown, since the lost events may have held it; in
    /// [`Mode::Shadow`], as a driven core's is the driver's.
    fn snapshot(&self) -> Snapshot {
        let mut links = [None; MAX_LINKS];
        for (out, &(link, encrypted)) in links.iter_mut().zip(self.phones.iter().flatten()) {
            let encrypted = encrypted.then_some(true);
            *out = Some(LinkStatus { link, role: LeConnRole::Peripheral, peer: PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([0; 6]) }, encrypted });
        }
        Snapshot { at: self.now, links, advertising: self.advertising, scanning: false, initiating: false, anchor: None }
    }
}

/// The chip as the core holds it, as a snapshot's bytes ([`trace::encode`]): each phone's link,
/// encrypted once secure, the central links, and what it advertises, scans and initiates.
fn view(core: &Core, out: &mut [u8; trace::SNAPSHOT_MAX]) -> usize {
    let state = &core.state;
    let radio = &state.radio;
    let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) };
    let phones = state.phones.links().map(|l| LinkStatus { link: l.link, role: LeConnRole::Peripheral, peer, encrypted: match l.security {
        Security::Secure => Some(true),
        Security::Unknown => None,
        Security::Unsecured | Security::Pairing { .. } => Some(false),
    } });
    let centrals = state.centrals.links.iter().flatten().map(|c| LinkStatus { link: c.link, role: LeConnRole::Central, peer, encrypted: None });
    let mut links = [None; MAX_LINKS];
    for (slot, l) in links.iter_mut().zip(phones.chain(centrals)) {
        *slot = Some(l);
    }
    let s = Snapshot { at: Instant(0), links, advertising: radio.advertising.is_some(), scanning: radio.scanning.is_some(), initiating: radio.initiating.is_some(), anchor: None };
    trace::encode(&s, out)
}

/// The `i`th of the records the shadow keeps as they change, in `out`: its kind and length.
#[inline(never)]
pub fn kept_record(core: &Core, goals: &Goals, i: usize, out: &mut [u8; CENTRAL_RECORD]) -> (u8, usize) {
    match i {
        0 => (record::GOALS, record::encode_goals(goals, out.first_chunk_mut().unwrap_or(&mut [0; record::GOALS_MAX]))),
        1 => (record::VIEW, view(core, out.first_chunk_mut().unwrap_or(&mut [0; trace::SNAPSHOT_MAX]))),
        _ if i == KEPT_KINDS - 1 => (record::PAIRING, core.pairing_record(out.first_chunk_mut().unwrap_or(&mut [0; PAIRING_RECORD]))),
        _ => match Slot::ALL.get(i - 2) {
            Some(&slot) => (record::PHONES[slot.index()], core.phone_record(slot, out.first_chunk_mut().unwrap_or(&mut [0; PHONE_RECORD]))),
            None => (record::CENTRALS[i - 2 - MAX_PHONES], core.central_record(i - 2 - MAX_PHONES, out)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick_times(at: u64, next: impl Fn(u64) -> Option<u64>) -> impl Iterator<Item = u64> {
        let (mut now, mut asks, mut left) = (Instant(0), Some(Instant(0)), AT_ONCE);
        core::iter::from_fn(move || {
            now = owed_tick(now, asks, Instant(at), &mut left)?;
            asks = next(now.0).map(Instant);
            Some(now.0)
        })
    }

    #[test]
    fn every_tick_of_a_long_gap_is_given_at_its_time() {
        assert!(tick_times(5_000_000, |now| Some(now + 1_000)).take(6_000).eq((0..=5_000).map(|s| s * 1_000)));
    }

    #[test]
    fn a_core_that_keeps_asking_lets_its_caller_go() {
        assert_eq!(tick_times(10, Some).take(100).count(), AT_ONCE);
        assert_eq!(tick_times(10, |_| Some(0)).take(100).count(), AT_ONCE);
    }

    struct Steps(usize);

    impl Observer for Steps {
        fn stepped(&mut self, _: Instant, _: &State) {
            self.0 += 1;
        }
    }

    /// The core is stuck by hand: a slow spell that ended before its peripheral was last heard is
    /// asked for at every tick and never acted on.
    #[test]
    fn advance_returns_from_a_core_that_keeps_asking() {
        use wrist_ble::policy::goals::Want;
        use wrist_ble::policy::profile::HEART_RATE;
        let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([1; 6]) };
        let goals = Goals { radio_on: true, workout: true, peripherals: [Some(Want { profile: &HEART_RATE, peer, priority: 0 }), None, None], ..Goals::OFF };
        let mut s = Shadow::new(crate::INFO, goals, Steps(0));
        s.set_goals(Instant(0), goals);
        assert!(s.seed());
        let strap = &mut s.core.state.peers[0].as_mut().expect("the strap").machine;
        strap.slow_until = Some(Instant(1));
        strap.heard_at = Instant(100);
        s.next = Some(Instant(100));
        s.observer.0 = 0;
        s.advance(Instant(200));
        assert_eq!(s.observer.0, 1 + AT_ONCE, "one at its time, then those that leave the clock where it was");
        assert_eq!((s.now, s.next), (Instant(200), Some(Instant(1))));
    }
}
