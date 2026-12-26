//! Who may connect and pair: the lock on new centrals, the wearer's window, and the whitelist
//! kept to the bonds, `Core::step` driven input by input.

use wrist_ble::policy::engine::{pairing_times, Core, Input, TO_ALL, TO_ONE};
use wrist_ble::Lost;
use wrist_ble::policy::goals::{Goals, PhoneGoal, ScanGoal, Want};
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::policy::pairing::PAIRING_WINDOW;
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::status::{status, Admission, PhoneStatus};
use wrist_ble::{
    AddrKind, Admits, AdvParams, BdAddr, BondOp, ConnHandle, Duration, Failure, FailureKind, Instant, LeConnRole, LinkParams, LinkStatus, Millis, Op, OpId,
    OpKind, Outcome, PairingEvent, PairingStep, PeerAddr, RadioEvent, Reason, ResetCause, SixDigits, Snapshot,
};
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_bluenrg2::{Scheduler, CAPABILITIES, INFO};

/// As the menu asks of a phone on battery, so that no ask of the link holds the radio.
const PARAMS: LinkParams = LinkParams { interval: Duration::from_u16(100), latency: 4, timeout: Duration::from_u16(600) };
const SCAN: ScanGoal = ScanGoal { duration: Millis::secs(5), duty: wrist_ble::ScanDuty::new(160, 96).unwrap() };
const ADMIT: Op = Op::Bonds(BondOp::Admit);
const RESOLVE: Op = Op::Bonds(BondOp::Resolve);

fn first() -> ConnHandle {
    ConnHandle::new(0x801)
}

fn second() -> ConnHandle {
    ConnHandle::new(0x802)
}

fn peer(n: u8) -> PeerAddr {
    PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([n, 9, 9, 9, 9, 0xC0]) }
}

/// Answers every operation as accepted at once, and advertising, a scan, the whitelist and a
/// comparison's answer as done; a whitelist is refused while `refuse` is set, and its private
/// addresses while `unresolved` is.
struct Harness {
    core: Core<'static>,
    now: Instant,
    ops: Vec<Op>,
    next_id: u16,
    refuse: bool,
    unresolved: Option<FailureKind>,
    /// How directed advertising is refused, if it is.
    undirected: Option<FailureKind>,
}

impl Harness {
    /// The chip up, a second phone wanted beside the first, the bonds yet unread.
    fn new() -> Self {
        let mut h = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), next_id: 1, refuse: false, unresolved: None, undirected: None };
        h.step(Input::Goals(Goals { radio_on: true, phone: PhoneGoal { beside: true, ..Goals::OFF.phone }, ..Goals::OFF }));
        h.start();
        h
    }

    /// Up with `bonds` read, what that took forgotten.
    fn bonded(bonds: u8) -> Self {
        let mut h = Self::new();
        h.at(100, Input::Bonds { kept: bonds });
        h.ops.clear();
        h
    }

    fn start(&mut self) {
        let id = self.core.state.chip.starting().expect("a start in flight");
        self.step(Input::Started(id, Ok(INFO)));
    }

    fn step(&mut self, input: Input) {
        let out = self.core.step(self.now, input);
        if let Some(a) = out.chip {
            assert!(matches!(a, wrist_ble::policy::chip::Action::Start(_)), "{a:?}");
        }
        if let Some(op) = out.op {
            self.ops.push(op);
            let refused = match op {
                ADMIT => self.refuse.then_some(FailureKind::Unknown),
                RESOLVE => self.unresolved,
                Op::Advertise(Some(AdvParams { admits: Some(Admits::One(_)), .. })) => self.undirected,
                _ => None,
            };
            if let Some(kind) = refused {
                return self.step(Input::Submitted(Err(Failure { kind, native: 0x0C })));
            }
            let id = OpId(self.next_id);
            self.next_id += 1;
            self.step(Input::Submitted(Ok(id)));
            if matches!(op.kind(), OpKind::Advertise | OpKind::Scan | OpKind::Bonds | OpKind::CancelConnect | OpKind::ConfirmNumeric) {
                self.step(Input::Radio(RadioEvent::Done(id, Ok(Outcome::Done))));
            }
        }
    }

    fn at(&mut self, ms: u64, input: Input) {
        self.now = Instant(ms);
        self.step(input);
    }

    fn radio(&mut self, ms: u64, e: RadioEvent) {
        self.at(ms, Input::Radio(e));
    }

    /// The core's timers run to `ms`.
    fn run_to(&mut self, ms: u64) {
        while let Some(next) = self.core.step(self.now, Input::Tick).next.filter(|n| n.0 <= ms && *n > self.now) {
            self.at(next.0, Input::Tick);
        }
        self.at(ms, Input::Tick);
    }

    fn up(&mut self, ms: u64, link: ConnHandle, n: u8) {
        self.radio(ms, RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: peer(n), params: Some(PARAMS) });
    }

    /// Phone 7, bonded and at its public address, links and encrypts.
    fn known_up(&mut self, ms: u64) {
        let peer = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([7, 9, 9, 9, 9, 0x40]) };
        self.radio(ms, RadioEvent::LinkUp { link: first(), role: LeConnRole::Peripheral, peer, params: Some(PARAMS) });
        self.encrypted(ms + 200, first());
        self.ops.clear();
    }

    fn encrypted(&mut self, ms: u64, link: ConnHandle) {
        self.radio(ms, RadioEvent::Encryption { link, on: Ok(true) });
    }

    /// The phone's digits compared, and answered yes.
    fn compared(&mut self, ms: u64, link: ConnHandle) {
        let digits = SixDigits::from_low_digits(123_456);
        self.radio(ms, RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Numeric(digits) }));
        self.step(Input::Answer(digits, true));
    }

    fn down(&mut self, ms: u64, link: ConnHandle) {
        self.radio(ms, RadioEvent::LinkDown { link, reason: Reason::REMOTE_USER_TERMINATED_CONN });
    }

    fn pairing(&self) -> Admission {
        status(&self.core.state, self.now).pairing
    }

    /// Whom the advertising the core's record has admits.
    fn admits(&self) -> Option<Admits> {
        self.core.state.radio.advertising.and_then(|a| a.admits)
    }

    fn line(&self) -> String {
        let mut s = String::new();
        status(&self.core.state, self.now).write_line(&mut s).unwrap();
        s
    }

    /// The operations since they were last taken: advertising for whom, its stop, the whitelist,
    /// and the rest by kind.
    fn took(&mut self) -> Vec<String> {
        std::mem::take(&mut self.ops)
            .into_iter()
            .map(|op| match op {
                Op::Advertise(Some(AdvParams { admits: Some(Admits::One(to)), .. })) => format!("advertise to {}", to.addr.raw()[0]),
                Op::Advertise(Some(a)) => format!("advertise {:?}", a.admits.expect("connectable")).to_lowercase(),
                Op::Advertise(None) => "stop".into(),
                ADMIT => "whitelist".into(),
                RESOLVE => "resolve".into(),
                op => format!("{:?}", op.kind()),
            })
            .collect()
    }
}

/// Unread, the bonds are taken to be none, and a watch that keeps none is found by any central.
#[test]
fn with_no_bond_any_central_is_taken() {
    let mut h = Harness::new();
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["advertise anyone".to_owned()], Some(Admits::Anyone), Admission::Open { left: None }));
    h.at(100, Input::Bonds { kept: 0 });
    h.run_to(600_000);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec![], Some(Admits::Anyone), Admission::Open { left: None }));
    assert!(h.line().ends_with(" pairing=open"), "{}", h.line());
}

/// A watch that keeps a bond rests locked: the whitelist is made of its bonds before advertising
/// filters by it, and the status says so.
#[test]
fn with_a_bond_only_bonded_centrals_are_taken() {
    let mut h = Harness::new();
    h.ops.clear();
    h.at(100, Input::Bonds { kept: 1 });
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"]);
    assert_eq!((h.admits(), h.pairing()), (Some(Admits::Bonded), Admission::Locked));
    assert!(matches!(status(&h.core.state, h.now).phone, PhoneStatus::Discoverable { interval_ms: Some(_) }));
    assert!(h.line().ends_with(" pairing=locked"), "{}", h.line());
    h.run_to(600_000);
    assert_eq!((h.took(), h.admits()), (vec![], Some(Admits::Bonded)), "locked is where it rests");
}

/// The wearer opens pairing: any central is taken for the window and no longer, the core waking
/// itself to close it, with the whitelist as it was.
#[test]
fn the_wearer_opens_pairing_for_the_window() {
    let mut h = Harness::bonded(1);
    let opened = 10_000;
    h.at(opened, Input::Pairing(true));
    assert_eq!(h.took(), ["stop", "advertise anyone"]);
    assert_eq!(h.pairing(), Admission::Open { left: Some(PAIRING_WINDOW) });
    assert!(h.line().ends_with(" pairing=open(180s)"), "{}", h.line());
    let until = opened + u64::from(PAIRING_WINDOW.0);
    assert_eq!(h.core.step(h.now, Input::Tick).next, Some(Instant(until)), "the window's end is the core's own alarm");
    let shape = |h: &Harness, ms| status(&h.core.state, Instant(ms)).shape();
    assert_eq!(shape(&h, opened), shape(&h, until - 1), "the time left is no change of state");
    assert_ne!(shape(&h, opened), shape(&h, until));
    h.run_to(until - 1);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec![], Some(Admits::Anyone), Admission::Open { left: Some(Millis(1)) }));
    h.run_to(until);
    assert_eq!(h.took(), ["stop", "advertise bonded"], "the bonds as they were, so the whitelist as it was");
    assert_eq!((h.admits(), h.pairing()), (Some(Admits::Bonded), Admission::Locked));
    h.run_to(until + 600_000);
    assert_eq!(h.took(), [] as [&str; 0]);
}

/// On battery the watch advertises slowly, but a window the wearer opened advertises as on the
/// cable, until it closes, by its end or a phone's pairing. A watch open only because it keeps no
/// bond was asked nothing, so it stays slow.
#[test]
fn a_window_the_wearer_opened_advertises_fast() {
    let interval = |h: &Harness| h.core.state.radio.advertising.map(|a| a.interval.min().as_u16());
    let (slow, fast) = (Some(1636), Some(160));
    let mut h = Harness::bonded(1);
    h.run_to(1_000);
    assert_eq!(interval(&h), slow, "locked, on battery");
    h.at(10_000, Input::Pairing(true));
    assert_eq!(interval(&h), fast, "open");
    let until = 10_000 + u64::from(PAIRING_WINDOW.0);
    h.run_to(until - 1);
    assert_eq!(interval(&h), fast, "to the window's end");
    h.run_to(until);
    assert_eq!(interval(&h), slow, "and no longer");
    h.at(until + 1_000, Input::Pairing(true));
    h.up(until + 2_000, first(), 1);
    h.encrypted(until + 2_300, first());
    h.radio(until + 2_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    h.run_to(until + 3_000);
    assert_eq!(interval(&h), slow, "a phone's pairing closed it");
    let mut h = Harness::bonded(0);
    h.at(10_000, Input::Pairing(true));
    assert_eq!(interval(&h), slow, "no bond: nothing was opened");
    let mut h = Harness::bonded(1);
    let strap = Want { profile: &HEART_RATE, peer: peer(7), priority: 0 };
    h.at(1_000, Input::Goals(Goals { peripherals: [Some(strap), None, None], ..*h.core.goals() }));
    h.run_to(2_000);
    let (slow, fast) = (Some(1592), Some(792));
    assert_eq!(interval(&h), slow, "beside a strap, locked");
    h.ops.clear();
    h.at(10_000, Input::Pairing(true));
    let retimed = ["CancelConnect", "stop", "advertise anyone", "Connect"];
    assert_eq!((h.took(), interval(&h)), (retimed.map(String::from).to_vec(), fast), "beside a strap being sought, open at once");
    h.at(20_000, Input::Pairing(false));
    let retimed = ["CancelConnect", "stop", "advertise bonded", "Connect"];
    assert_eq!((h.took(), interval(&h)), (retimed.map(String::from).to_vec(), slow), "and closed at once");
}

#[test]
fn the_wearer_closes_pairing() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.ops.clear();
    h.at(20_000, Input::Pairing(false));
    assert_eq!((h.took(), h.pairing()), (vec!["stop".to_owned(), "advertise bonded".to_owned()], Admission::Locked));
    // With no bond there is nothing to close, nor to open: no window, so no end to show.
    let mut h = Harness::bonded(0);
    h.at(10_000, Input::Pairing(false));
    assert_eq!((h.took(), h.pairing()), (vec![], Admission::Open { left: None }));
    h.at(20_000, Input::Pairing(true));
    assert_eq!((h.took(), h.pairing()), (vec![], Admission::Open { left: None }));
    // A bond read later, a strap's, finds no window waiting.
    h.at(30_000, Input::Bonds { kept: 1 });
    assert_eq!(h.pairing(), Admission::Locked);
    // A window open as the last bond goes has no end to show: the watch is open without it.
    h.at(40_000, Input::Pairing(true));
    h.at(50_000, Input::Bonds { kept: 0 });
    assert_eq!(h.pairing(), Admission::Open { left: None });
}

/// The window is for one phone's pairing: it closes as that pairing completes, whatever the
/// bonds then read, so a phone pairing again from an address already bonded closes it too; and
/// the whitelist then takes the bonds in. Bonds read without a phone's pairing, one forgotten or a
/// strap's, leave the window open.
#[test]
fn a_phones_pairing_closes_pairing() {
    let mut h = Harness::bonded(2);
    h.at(10_000, Input::Pairing(true));
    h.ops.clear();
    h.at(20_000, Input::Bonds { kept: 1 });
    assert_eq!((h.took(), h.pairing()), (vec![], Admission::Open { left: Some(Millis(170_000)) }), "a bond forgotten");
    h.at(25_000, Input::Bonds { kept: 2 });
    assert_eq!((h.took(), h.pairing()), (vec![], Admission::Open { left: Some(Millis(165_000)) }), "a strap's bond");
    h.up(30_000, first(), 1);
    h.compared(30_200, first());
    h.encrypted(30_300, first());
    h.ops.clear();
    h.radio(30_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    assert_eq!(h.pairing(), Admission::Locked, "the bonds unchanged");
    assert_eq!(h.took(), ["whitelist", "resolve", "advertise bonded"]);
    h.run_to(600_000);
    assert_eq!(h.took(), [] as [&str; 0], "the window's end is no longer an alarm");
}

/// A bonded central encrypting with the keys it kept is let go once it has settled, and leaves
/// the window open for the phone it was opened for, whose own pairing closes it.
#[test]
fn a_bonded_central_coming_back_leaves_pairing_open() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.up(14_600, first(), 1);
    h.radio(15_000, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    h.encrypted(15_003, first());
    h.ops.clear();
    h.run_to(17_599);
    assert_eq!((h.took(), h.admits()), (vec![], None), "settling, with no advertising beside it");
    h.run_to(17_600);
    assert_eq!((h.took(), h.pairing()), (vec!["Disconnect".to_owned()], Admission::Open { left: Some(Millis(172_400)) }));
    h.down(17_650, first());
    assert_eq!((h.took(), h.admits()), (vec!["advertise anyone".to_owned()], Some(Admits::Anyone)));
    h.up(20_000, second(), 2);
    let digits = SixDigits::from_low_digits(123_456);
    h.radio(21_000, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Numeric(digits) }));
    h.at(25_000, Input::Answer(digits, true));
    assert_eq!(h.pairing(), Admission::Open { left: Some(Millis(165_000)) }, "answered, not completed");
    h.encrypted(25_050, second());
    h.run_to(26_400);
    assert!(!h.took().contains(&"Disconnect".to_owned()), "encrypted, its pairing yet to complete");
    h.radio(26_450, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    assert_eq!(h.pairing(), Admission::Locked);
    h.run_to(60_000);
    assert_eq!((h.took(), h.admits()), (vec!["resolve".to_owned(), "advertise bonded".into()], Some(Admits::Bonded)));
}

#[test]
fn opening_pairing_lets_every_linked_phone_go() {
    let mut h = Harness::bonded(2);
    h.up(1_000, first(), 1);
    h.encrypted(1_200, first());
    h.up(2_000, second(), 2);
    h.encrypted(2_200, second());
    h.ops.clear();
    h.at(10_000, Input::Pairing(true));
    h.down(10_050, first());
    h.down(10_100, second());
    assert_eq!(h.took(), ["Disconnect", "Disconnect", "advertise anyone"]);
}

/// A link whose pairing failed, or whose security a resync could not read, would keep the new
/// phone out for the whole window.
#[test]
fn opening_pairing_lets_a_link_with_no_pairing_ahead_go() {
    for known in [true, false] {
        let mut h = Harness::bonded(1);
        h.up(1_000, first(), 1);
        if known {
            h.radio(1_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Failed(None) }));
        } else {
            let mut links = [None; wrist_ble::MAX_LINKS];
            links[0] = Some(LinkStatus { link: first(), role: LeConnRole::Peripheral, peer: peer(1), encrypted: None });
            h.at(1_500, Input::Snapshot(Ok(Snapshot { at: h.now, links, advertising: false, scanning: false, initiating: false, anchor: None })));
        }
        h.ops.clear();
        h.at(10_000, Input::Pairing(true));
        h.down(10_050, first());
        assert_eq!(h.took().first().map(String::as_str), Some("Disconnect"), "known: {known}");
        assert_eq!(h.admits(), Some(Admits::Anyone), "known: {known}");
    }
}

/// A phone that never answers the ask of its link is let go all the same.
#[test]
fn an_unanswered_ask_does_not_hold_a_phone_in_the_window() {
    let mut h = Harness::bonded(1);
    let params = Some(LinkParams { latency: 0, ..PARAMS });
    h.radio(1_000, RadioEvent::LinkUp { link: first(), role: LeConnRole::Peripheral, peer: peer(1), params });
    h.encrypted(1_200, first());
    assert!(h.core.pending().is_some_and(|p| p.op.kind() == OpKind::UpdateParams));
    h.ops.clear();
    h.at(10_000, Input::Pairing(true));
    assert_eq!(h.took(), ["Disconnect"]);
}

/// A hang-up the chip refused is not tried again once the window it was for is closed.
#[test]
fn a_window_closed_before_its_hang_up_keeps_the_phone() {
    let mut h = Harness::bonded(1);
    h.up(1_000, first(), 1);
    h.encrypted(1_200, first());
    h.now = Instant(10_000);
    let asked = h.core.step(h.now, Input::Pairing(true)).op;
    assert!(matches!(asked, Some(Op::Disconnect(..))), "{asked:?}");
    h.ops.clear();
    h.step(Input::Submitted(Err(Failure { kind: FailureKind::Busy, native: 0 })));
    h.at(10_100, Input::Pairing(false));
    h.run_to(20_000);
    assert!(!h.took().contains(&"Disconnect".to_owned()));
}

/// The completion of a new phone's pairing lost, the window closes once it is taken as lost, and the
/// phone keeps its link.
#[test]
fn a_pairing_whose_completion_is_lost_closes_pairing() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.up(11_000, second(), 2);
    h.compared(12_000, second());
    h.encrypted(12_100, second());
    h.ops.clear();
    h.run_to(60_000);
    assert_eq!(h.pairing(), Admission::Locked);
    assert!(!h.took().contains(&"Disconnect".to_owned()));
}

/// The window's end leaves a pairing under way alone: nothing advertises beside it until it completes.
#[test]
fn a_pairing_outlasting_the_window_goes_on() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.up(180_000, second(), 2);
    h.compared(185_000, second());
    h.ops.clear();
    h.run_to(191_000);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec![], None, Admission::Locked));
    h.encrypted(191_100, second());
    h.run_to(192_000);
    assert_eq!((h.took(), h.admits()), (vec![], None));
    h.radio(192_100, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    assert_eq!(h.admits(), Some(Admits::Bonded));
}

/// A new pairing completing on a link a resync could not read the security of closes the window.
#[test]
fn a_pairing_completed_past_an_unread_resync_closes_pairing() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.up(20_000, first(), 1);
    h.encrypted(25_000, first());
    h.radio(25_100, RadioEvent::EventsLost(Lost::Chip));
    let mut links = [None; wrist_ble::MAX_LINKS];
    links[0] = Some(LinkStatus { link: first(), role: LeConnRole::Peripheral, peer: peer(1), encrypted: None });
    h.step(Input::Snapshot(Ok(Snapshot { at: h.now, links, advertising: false, scanning: false, initiating: false, anchor: None })));
    h.radio(25_200, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    assert_eq!(h.pairing(), Admission::Locked);
}

/// The first central to bond locks a watch that had none.
#[test]
fn the_first_bond_locks_the_watch() {
    let mut h = Harness::bonded(0);
    h.at(10_000, Input::Bonds { kept: 1 });
    assert_eq!((h.took(), h.pairing()), (vec!["stop".to_owned(), "whitelist".to_owned(), "resolve".to_owned(), "advertise bonded".to_owned()], Admission::Locked));
    // And forgetting the last opens it, with no whitelist to make.
    h.at(20_000, Input::Bonds { kept: 0 });
    assert_eq!((h.took(), h.pairing()), (vec!["stop".to_owned(), "advertise anyone".to_owned()], Admission::Open { left: None }));
}

/// The chip takes no change to its whitelist under advertising that filters by it: a change in
/// the bonds stops that first, and it starts again on the list made anew.
#[test]
fn the_whitelist_follows_the_bonds() {
    let mut h = Harness::bonded(2);
    h.at(10_000, Input::Bonds { kept: 1 });
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"], "a bond forgotten");
    h.at(20_000, Input::Bonds { kept: 2 });
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"], "a bond made");
    // Under advertising that does not filter, the list is made when next it is wanted.
    h.at(30_000, Input::Pairing(true));
    h.at(31_000, Input::Bonds { kept: 1 });
    assert_eq!(h.took(), ["stop", "advertise anyone"]);
    h.at(32_000, Input::Pairing(false));
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"]);
}

/// A chip that restarts has lost its whitelist, and lost events may hide what became of it: it
/// is made again before advertising filters by it.
#[test]
fn the_whitelist_is_made_again_after_a_restart_and_a_resync() {
    let mut h = Harness::bonded(1);
    h.radio(10_000, RadioEvent::ChipReset(ResetCause::Watchdog));
    h.start();
    assert_eq!(h.took(), ["whitelist", "resolve", "advertise bonded"], "the bonds are the core's to remember across it");
    h.radio(20_000, RadioEvent::EventsLost(Lost::Chip));
    let advertising = Snapshot { at: h.now, links: [None; wrist_ble::MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    h.step(Input::Snapshot(Ok(advertising)));
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"]);
}

/// A whitelist the chip refuses is asked again after the backoff, nothing filtered starts
/// without it, and the wearer can still open pairing, which needs none.
#[test]
fn a_refused_whitelist_starts_nothing_that_filters_by_it() {
    let mut h = Harness::new();
    h.ops.clear();
    h.refuse = true;
    h.at(100, Input::Bonds { kept: 1 });
    assert_eq!(h.took(), ["stop", "whitelist"]);
    h.run_to(1_000);
    assert_eq!(h.admits(), None);
    h.at(1_000, Input::Pairing(true));
    assert!(h.took().ends_with(&["advertise anyone".to_owned()]), "open, no list is needed");
    h.at(2_000, Input::Pairing(false));
    h.refuse = false;
    h.run_to(60_000);
    let took = h.took();
    assert_eq!(took.last().map(String::as_str), Some("advertise bonded"), "{took:?}");
    assert_eq!(took.iter().position(|op| op == "advertise bonded").map(|i| took[i - 2].as_str()), Some("whitelist"), "{took:?}");
}

/// The chip is asked once for each list made, and never restarted for refusing.
#[test]
fn private_addresses_unresolved_leave_the_whitelist_alone() {
    let mut h = Harness::bonded(1);
    h.unresolved = Some(FailureKind::Unknown);
    for n in 1..=10 {
        h.at(n * 10_000, Input::Bonds { kept: 1 + (n % 2) as u8 });
        assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"]);
        assert_eq!((h.admits(), h.core.state.chip.starting()), (Some(Admits::Bonded), None));
    }
    h.run_to(600_000);
    assert_eq!(h.took(), [] as [&str; 0], "asked again with the bonds unchanged");
}

/// The new key may be for a bond listed as before, so the whitelist stands.
#[test]
fn a_new_pairing_has_private_addresses_resolved_again() {
    let mut h = Harness::bonded(1);
    h.up(1_000, first(), 1);
    h.radio(1_300, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    h.encrypted(1_303, first());
    assert!(!h.took().contains(&"resolve".to_owned()), "a bonded central back with its keys");
    h.down(2_000, first());
    h.up(10_000, first(), 1);
    h.ops.clear();
    let digits = SixDigits::from_low_digits(123_456);
    h.radio(11_000, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Numeric(digits) }));
    h.at(15_000, Input::Answer(digits, true));
    h.encrypted(15_050, first());
    assert!(!h.took().contains(&"resolve".to_owned()), "the key is not yet kept");
    h.radio(15_200, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    assert_eq!(h.took(), ["resolve", "advertise bonded"]);
}

/// The watch advertises to the whitelist between, makes a new one at once, and never restarts the
/// chip for it.
#[test]
fn private_addresses_that_may_yet_be_taken_are_asked_again() {
    for kind in [FailureKind::Busy, FailureKind::NotTaken, FailureKind::NoResources, FailureKind::Timeout, FailureKind::ModeExclusion] {
        let mut h = Harness::bonded(1);
        h.unresolved = Some(kind);
        h.at(10_000, Input::Bonds { kept: 2 });
        assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"], "{kind:?}");
        assert_eq!(pairing_record(&h), [2], "{kind:?}");
        h.run_to(10_999);
        assert_eq!(h.took(), [] as [&str; 0], "{kind:?}: before the backoff");
        h.run_to(600_000);
        let took = h.took();
        assert!(took.len() > 30 && took.chunks(3).all(|t| t == ["stop", "resolve", "advertise bonded"]), "{kind:?}: {took:?}");
        assert_eq!((h.admits(), h.core.state.chip.starting()), (Some(Admits::Bonded), None), "{kind:?}");
        h.at(600_001, Input::Bonds { kept: 1 });
        assert_eq!(h.took(), ["stop", "whitelist", "advertise bonded"], "{kind:?}: a whitelist waited");
        h.unresolved = None;
        h.run_to(700_000);
        assert_eq!(h.took(), ["stop", "resolve", "advertise bonded"], "{kind:?}");
        assert_eq!(pairing_record(&h), [1], "{kind:?}");
    }
}

/// Advertising to the whitelist does not wait with them, and a record made meanwhile holds them owed.
#[test]
fn private_addresses_wait_for_a_scan_to_end() {
    let mut h = Harness::bonded(1);
    let goals = |discoverable, scan| Goals { radio_on: true, scan, phone: PhoneGoal { beside: true, discoverable, ..Goals::OFF.phone }, ..Goals::OFF };
    let scan = |s| goals(true, s);
    // A scan that starts first keeps its room for the advertising made again beside it.
    h.at(1_000, Input::Goals(goals(false, None)));
    h.at(1_100, Input::Goals(goals(false, Some(SCAN))));
    h.at(1_200, Input::Goals(scan(Some(SCAN))));
    assert!(h.core.state.radio.scanning.is_some() && h.core.state.radio.advertising.is_some(), "{:?}", h.took());
    h.ops.clear();
    h.at(2_000, Input::Bonds { kept: 2 });
    assert_eq!(h.took(), ["stop", "whitelist", "advertise bonded"]);
    assert_eq!(pairing_record(&h), [2]);
    let mut other = Harness::bonded(1);
    assert!(other.core.resume_pairing(&[2]));
    assert_eq!(pairing_record(&other), [2]);
    let owed = format!("{:?}", other.core);
    assert!(other.core.resume_pairing(&[1]));
    assert_eq!(pairing_record(&other), [1]);
    assert!(owed != format!("{:?}", other.core), "the model tells states apart by it");
    h.step(Input::Goals(scan(None)));
    h.radio(3_000, RadioEvent::ScanDone);
    assert_eq!(h.took().iter().filter(|op| *op != "Scan").collect::<Vec<_>>(), ["stop", "resolve", "advertise bonded"]);
    assert_eq!(pairing_record(&h), [1]);
}

/// The core's record of its pairing: whether the whitelist is made, then the window's end while
/// it is open or ended.
fn pairing_record(h: &Harness) -> Vec<u8> {
    let mut out = [0; wrist_ble::policy::engine::PAIRING_RECORD];
    let n = h.core.pairing_record(&mut out);
    out[..n].to_vec()
}

/// The window's end at `ms` after whether the whitelist is made, as the record holds them.
fn made_until(made: u8, ms: u64) -> Vec<u8> {
    [[made].as_slice(), &ms.to_le_bytes()].concat()
}

#[test]
fn the_pairing_record_holds_the_whitelist_and_the_window() {
    assert_eq!(pairing_record(&Harness::new()), [0u8; 0], "no list, no window");
    let mut h = Harness::bonded(1);
    assert_eq!(pairing_record(&h), [1]);
    h.at(10_000, Input::Pairing(true));
    assert_eq!(pairing_record(&h), made_until(1, 10_000 + u64::from(PAIRING_WINDOW.0)));
    h.run_to(10_000 + u64::from(PAIRING_WINDOW.0) + 1);
    assert_eq!(pairing_record(&h), made_until(1, 10_000 + u64::from(PAIRING_WINDOW.0)), "ended, not closed");
    h.refuse = true;
    h.at(200_000, Input::Bonds { kept: 2 });
    assert_eq!(pairing_record(&h), made_until(0, 10_000 + u64::from(PAIRING_WINDOW.0)));
}

/// A core that reads the phone waited for back takes the same turns, with a window's end or none.
#[test]
fn the_pairing_record_holds_the_phone_waited_for() {
    assert!(pairing_times(1).next().is_none() && pairing_times(9).eq(std::iter::once(1..9)), "none waited for");
    for window in [false, true] {
        let mut h = left_by(AddrKind::PUBLIC, 7);
        if window {
            h.at(3_000, Input::Pairing(true));
            h.run_to(3_000 + u64::from(PAIRING_WINDOW.0) + 1);
        }
        let record = pairing_record(&h);
        assert_eq!(record.len(), if window { 24 } else { 16 });
        let times: Vec<_> = pairing_times(record.len()).map(|at| u64::from_le_bytes(record[at].try_into().unwrap())).collect();
        let until = 3_000 + u64::from(PAIRING_WINDOW.0);
        assert_eq!(times, if window { vec![until, LEFT] } else { vec![LEFT] });
        let mut other = Harness::bonded(2);
        assert!(other.core.resume_pairing(&record));
        assert_eq!(pairing_record(&other), record);
        for cut in 2..record.len() {
            assert_eq!(other.core.resume_pairing(&record[..cut]), cut == 9 || cut == 16, "{cut} bytes");
        }
        assert!(other.core.resume_pairing(&record));
        other.at(190_000, Input::Tick);
        for ms in (200_000..260_000).step_by(1_000) {
            h.run_to(ms);
            other.run_to(ms);
            assert_eq!(other.admits(), h.admits(), "{ms}");
        }
    }
}

/// A core that read the record back, as a dump's catch-up does, has the window it held and a
/// whitelist made; one not made is made as it would be. A record it cannot read changes nothing.
#[test]
fn a_pairing_record_read_back_restores_the_window_and_a_made_whitelist() {
    let mut h = Harness::new();
    h.refuse = true;
    h.at(100, Input::Bonds { kept: 1 });
    assert_eq!((pairing_record(&h), h.admits()), (vec![], None));
    for unread in [&[3][..], &[0, 0], &[1; 8], &[1; 10], &made_until(3, 0)] {
        assert!(!h.core.resume_pairing(unread), "{unread:?}");
    }
    assert!(h.core.resume_pairing(&[0]));
    h.ops.clear();
    h.run_to(1_000);
    assert_eq!((h.took().contains(&"advertise bonded".to_owned()), h.admits()), (false, None), "not made, so asked again");
    assert!(h.core.resume_pairing(&made_until(1, 500)));
    h.ops.clear();
    h.at(1_100, Input::Tick);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["advertise bonded".to_owned()], Some(Admits::Bonded), Admission::Locked), "made: no list asked");
    assert_eq!(pairing_record(&h), made_until(1, 500));
    assert!(h.core.resume_pairing(&made_until(0, 90_000)));
    h.at(1_200, Input::Tick);
    assert_eq!((h.admits(), h.pairing()), (Some(Admits::Anyone), Admission::Open { left: Some(Millis(88_800)) }));
    assert_eq!(pairing_record(&h), made_until(1, 90_000), "a made list is kept");
    assert!(h.core.resume_pairing(&[]));
    assert_eq!(pairing_record(&h), [1]);
}

/// Bonds a record left are taken with the whitelist the next record says was made of them; a read
/// a record says failed, with none before it, closes the watch.
#[test]
fn bonds_read_back_wait_for_what_was_made_of_them() {
    for (kept, took, admits) in [(Some(1), vec!["stop", "advertise bonded"], Some(Admits::Bonded)), (None, vec!["stop"], None)] {
        let mut h = Harness::new();
        h.refuse = true;
        h.ops.clear();
        h.core.resume_bonds(kept);
        assert!(h.core.resume_pairing(&[1]));
        h.at(100, Input::Tick);
        assert_eq!(h.took(), took, "{kept:?}");
        assert_eq!(h.admits(), admits, "{kept:?}");
    }
}

/// With one phone linked and its slot free the watch advertises for a second, and with both
/// linked for none; to bonded centrals while locked, to any while no bond is kept.
#[test]
fn advertising_resumes_with_one_phone_up_and_stops_at_two() {
    for (bonds, admits, word) in [(0, Admits::Anyone, "advertise anyone"), (1, Admits::Bonded, "advertise bonded")] {
        let mut h = Harness::bonded(bonds);
        h.up(1_000, first(), 1);
        assert_eq!(h.took(), [word], "{bonds} bonded: beside the first");
        assert_eq!(h.admits(), Some(admits));
        h.encrypted(1_200, first());
        h.ops.clear();
        h.up(2_000, second(), 2);
        h.encrypted(2_200, second());
        h.run_to(60_000);
        assert!(!h.took().iter().any(|op| op.starts_with("advertise")), "{bonds} bonded: no third is advertised for");
        assert_eq!((h.admits(), h.core.state.radio.peripheral), (None, 2));
        h.down(61_000, second());
        assert_eq!((h.took(), h.admits()), (vec![word.to_owned()], Some(admits)), "{bonds} bonded: a slot is free again");
        h.down(62_000, first());
        let last = if bonds == 0 { vec![] } else { vec!["stop", "advertise to 1"] };
        assert_eq!(h.took(), last, "{bonds} bonded: and goes on as the last leaves");
    }
}

/// A harness whose bonded phone `n`, on `kind`, linked, encrypted and left at 2 s.
fn left_by(kind: AddrKind, n: u8) -> Harness {
    let mut h = Harness::bonded(2);
    let peer = PeerAddr { kind, addr: BdAddr::new([n, 9, 9, 9, 9, if kind == AddrKind::PUBLIC { 0x40 } else { 0xC0 }]) };
    h.radio(1_000, RadioEvent::LinkUp { link: first(), role: LeConnRole::Peripheral, peer, params: Some(PARAMS) });
    h.encrypted(1_200, first());
    h.ops.clear();
    h.down(2_000, first());
    h
}

const LEFT: u64 = 2_000;
const TURN: u64 = TO_ONE.0 as u64;
const ROUND: u64 = TURN + TO_ALL.0 as u64;

/// Locked, the watch advertises to the phone that left and to every bonded central in turns, for
/// as long as none links.
#[test]
fn a_phone_that_left_is_advertised_to_in_turns() {
    for kind in [AddrKind::PUBLIC, AddrKind::RANDOM] {
        let mut h = left_by(kind, 7);
        assert_eq!(h.took(), ["stop", "advertise to 7"]);
        for round in [0, 1, 2_000] {
            let from = LEFT + round * ROUND;
            h.run_to(from + TURN - 1);
            assert!(matches!(h.admits(), Some(Admits::One(_))), "round {round}");
            h.ops.clear();
            h.run_to(from + TURN);
            assert_eq!(h.took(), ["stop", "advertise bonded"], "round {round}");
            assert!(h.core.takes_turns(h.now), "round {round}");
            h.run_to(from + ROUND - 1);
            assert_eq!((h.took(), h.admits()), (vec![], Some(Admits::Bonded)), "round {round}");
            h.run_to(from + ROUND);
            assert_eq!(h.took(), ["stop", "advertise to 7"], "round {round}");
        }
    }
}

/// Directed advertising ends the link of the phone it names, so none runs beside a phone's.
#[test]
fn nothing_is_directed_beside_a_phones_link() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.ops.clear();
    h.up(3_000, second(), 8);
    h.encrypted(3_200, second());
    h.run_to(LEFT + 3 * ROUND);
    assert_eq!((h.took(), h.admits()), (vec!["advertise bonded".to_owned()], Some(Admits::Bonded)));
}

/// A phone that never encrypted, one on a private address, which it may not come back from, and
/// one whose bond may have gone are waited for as any bonded central is.
#[test]
fn only_a_bonded_phone_at_its_identity_address_is_directed_to() {
    let leave = |h: &mut Harness| {
        h.ops.clear();
        h.down(5_000, first());
        h.run_to(5_000 + 2 * ROUND);
        assert!(!h.took().iter().any(|op| op.starts_with("advertise to")));
        assert_eq!(h.admits(), Some(Admits::Bonded));
    };
    let mut h = Harness::bonded(2);
    h.up(1_000, first(), 7);
    leave(&mut h);

    let mut h = Harness::bonded(2);
    let private = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([7, 9, 9, 9, 9, 0x59]) };
    h.radio(1_000, RadioEvent::LinkUp { link: first(), role: LeConnRole::Peripheral, peer: private, params: Some(PARAMS) });
    h.encrypted(1_200, first());
    leave(&mut h);

    let mut h = Harness::bonded(2);
    h.up(1_000, first(), 7);
    h.encrypted(1_200, first());
    h.at(4_000, Input::Bonds { kept: 1 });
    leave(&mut h);
}

/// A phone gone after its pairing encrypted the link and before it completed left no bond.
#[test]
fn a_phone_gone_before_its_pairing_completes_is_not_waited_for() {
    let mut h = Harness::bonded(2);
    h.at(1_000, Input::Pairing(true));
    assert!(!h.core.state.radio.advertising.unwrap().bonded_only());
    h.up(2_000, first(), 8);
    h.compared(2_200, first());
    h.encrypted(2_300, first());
    h.at(2_310, Input::Pairing(false));
    h.down(2_320, first());
    h.run_to(2_320 + 2 * ROUND);
    assert!(!h.took().contains(&"advertise to 8".to_owned()));
    assert_eq!(h.admits(), Some(Admits::Bonded));
}

/// A bond forgotten while its phone is advertised to takes that phone's turns away at once; the
/// bonds read again unchanged do not.
#[test]
fn a_forgotten_phone_loses_its_turn() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.at(3_000, Input::Bonds { kept: 2 });
    assert!(matches!(h.admits(), Some(Admits::One(_))));
    h.ops.clear();
    h.at(4_000, Input::Bonds { kept: 1 });
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"]);
    assert!(!h.core.takes_turns(h.now));
    h.run_to(4_000 + 2 * ROUND);
    assert_eq!((h.took(), h.admits()), (vec![], Some(Admits::Bonded)));
}

/// A new phone's bond may have taken the place of the one waited for.
#[test]
fn a_new_pairing_ends_the_wait_for_the_phone_before() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.at(3_000, Input::Pairing(true));
    assert_eq!(h.admits(), Some(Admits::Anyone), "the wearer's window takes no turns");
    h.up(4_000, second(), 8);
    h.compared(4_200, second());
    h.encrypted(4_300, second());
    h.radio(4_500, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    h.ops.clear();
    h.radio(5_000, RadioEvent::ChipReset(ResetCause::Watchdog));
    h.start();
    h.at(6_000, Input::Bonds { kept: 2 });
    h.run_to(6_000 + 2 * ROUND);
    assert!(!h.took().contains(&"advertise to 7".to_owned()));
}

/// A scan ends the turns, their wakes too, until it is over.
#[test]
fn a_scan_ends_the_turns_while_it_runs() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    let scan = ScanGoal { duration: Millis::secs(60), ..SCAN };
    h.at(3_000, Input::Goals(Goals { radio_on: true, scan: Some(scan), ..Goals::OFF }));
    let next = h.core.step(h.now, Input::Tick).next;
    assert_eq!((h.core.takes_turns(h.now), h.admits(), next), (false, Some(Admits::Bonded), Some(Instant(63_000))));
}

/// A peripheral's attempts share the radio with undirected advertising alone.
#[test]
fn a_sought_peripheral_ends_the_turns() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    let mut goals = Goals { radio_on: true, phone: PhoneGoal { beside: true, ..Goals::OFF.phone }, ..Goals::OFF };
    goals.peripherals[0] = Some(Want { peer: peer(9), profile: &HEART_RATE, priority: 0 });
    h.at(3_000, Input::Goals(goals));
    assert!(!h.core.takes_turns(h.now));
    h.run_to(3_000 + 2 * ROUND);
    assert!(!h.took()[2..].iter().any(|op| op.starts_with("advertise to")));
}

/// The chip refuses a new pairing beside a held link, so the window lets that go first; closed, a
/// second central is advertised for again.
#[test]
fn opening_pairing_lets_a_held_link_go() {
    let mut h = Harness::bonded(1);
    h.up(1_000, first(), 1);
    h.encrypted(1_200, first());
    h.ops.clear();
    h.at(10_000, Input::Pairing(true));
    assert_eq!(h.took(), ["Disconnect"]);
    assert!(h.line().starts_with("[ble] status phone=connected ") && h.line().ends_with(" pairing=open(180s)"), "{}", h.line());
    h.down(10_050, first());
    assert_eq!((h.took(), h.admits()), (vec!["stop".to_owned(), "advertise anyone".to_owned()], Some(Admits::Anyone)));
    h.up(11_000, second(), 2);
    h.compared(11_200, second());
    h.encrypted(11_300, second());
    h.radio(11_500, RadioEvent::Pairing(PairingEvent { link: second(), step: PairingStep::Complete }));
    assert_eq!(h.pairing(), Admission::Locked);
    h.ops.clear();
    h.at(12_000, Input::Bonds { kept: 2 });
    assert_eq!(h.took(), ["stop", "whitelist", "resolve", "advertise bonded"], "the new bond is in the list before it filters");
}

/// A goal for one phone at a time advertises beside no link.
#[test]
fn one_phone_at_a_time_advertises_beside_none() {
    let mut h = Harness::bonded(1);
    h.step(Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    h.up(1_000, first(), 1);
    h.encrypted(1_200, first());
    h.run_to(60_000);
    assert!(!h.took().iter().any(|op| op.starts_with("advertise")));
    assert_eq!(h.admits(), None);
}

/// Closed pairing keeps strangers from connecting, not a linked central from pairing: one let in
/// by its bond that has lost its key, or whose link came while pairing was open, is asked about
/// as ever, closed or open, the wearer's answer the guard; nothing is refused for them.
#[test]
fn a_linked_central_pairs_while_closed_the_wearer_asked() {
    let digits = SixDigits::from_low_digits(123_456);
    let asks = |h: &mut Harness| {
        h.up(20_000, first(), 1);
        h.ops.clear();
        h.radio(20_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Numeric(digits) }));
        (h.ops.clone(), status(&h.core.state, h.now).phone.ask())
    };
    let harness = |case| {
        let mut h = Harness::bonded(u8::from(case != "unbonded"));
        if case == "opened" {
            h.at(10_000, Input::Pairing(true));
        }
        h
    };
    for case in ["closed", "opened", "unbonded"] {
        let stops = if case == "opened" { vec![] } else { vec![Op::Advertise(None)] };
        assert_eq!(asks(&mut harness(case)), (stops, Some(Ask::Compare(digits))), "{case}");
        let mut h = harness(case);
        h.up(20_000, first(), 1);
        h.radio(20_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::PasskeyWanted }));
        assert_eq!(h.core.state.phones.wants_passkey().map(|l| l.link), Some(first()), "{case}: a passkey");
    }
}

/// A resync finds the links as the chip holds them and leaves who may pair as it was.
#[test]
fn a_resync_leaves_the_window_open() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::Pairing(true));
    h.radio(20_000, RadioEvent::EventsLost(Lost::Chip));
    let link = LinkStatus { link: first(), role: LeConnRole::Peripheral, peer: peer(1), encrypted: Some(true) };
    let mut links = [None; wrist_ble::MAX_LINKS];
    links[0] = Some(link);
    h.step(Input::Snapshot(Ok(Snapshot { at: h.now, links, advertising: false, scanning: false, initiating: false, anchor: None })));
    assert_eq!(h.pairing(), Admission::Open { left: Some(Millis(170_000)) });
    assert_eq!(h.admits(), None, "not beside the link found");
}

/// A failed read of the bonds closes the watch, which may keep one: nothing takes a connection,
/// no whitelist is made of bonds that may not exist, and the read is asked again after the
/// backoff, waking the core, until one succeeds.
#[test]
fn a_failed_read_of_the_bonds_closes_the_watch_until_one_succeeds() {
    for (kept, then) in [(0, vec!["advertise anyone"]), (1, vec!["whitelist", "resolve", "advertise bonded"])] {
        let mut h = Harness::new();
        assert!(h.core.bonds_due(h.now), "the chip up, the bonds unread");
        h.ops.clear();
        h.at(100, Input::BondsUnread);
        assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["stop".to_owned()], None, Admission::Locked));
        assert!(!h.core.bonds_due(h.now));
        assert_eq!(h.core.step(h.now, Input::Tick).next, Some(Instant(1_100)), "the backoff's end is an alarm");
        h.run_to(1_099);
        assert!(!h.core.bonds_due(h.now));
        h.run_to(1_100);
        assert!(h.core.bonds_due(h.now));
        h.at(1_100, Input::BondsUnread);
        assert_eq!(h.core.step(h.now, Input::Tick).next, Some(Instant(3_100)), "doubled");
        h.run_to(600_000);
        assert_eq!((h.took(), h.admits()), (vec![], None), "{kept}: closed while unread");
        assert!(h.core.bonds_due(h.now));
        h.at(600_000, Input::Bonds { kept });
        assert_eq!(h.took(), then, "{kept}");
        assert!(!h.core.bonds_due(h.now));
        assert_eq!(h.core.step(h.now, Input::Tick).next, None, "{kept}: no read is asked again");
    }
}

/// The wearer can still let a central in while the bonds are unreadable: the window opens, and
/// closes again to nothing.
#[test]
fn the_wearer_opens_pairing_while_the_bonds_are_unreadable() {
    let mut h = Harness::new();
    h.at(100, Input::BondsUnread);
    h.ops.clear();
    h.at(10_000, Input::Pairing(true));
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["advertise anyone".to_owned()], Some(Admits::Anyone), Admission::Open { left: Some(PAIRING_WINDOW) }));
    h.at(20_000, Input::Pairing(false));
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["stop".to_owned()], None, Admission::Locked));
}

/// No new phone can pair until the bonds are read, so the window lets a bonded one stay until then.
#[test]
fn a_window_with_the_bonds_unreadable_keeps_a_bonded_central() {
    let mut h = Harness::new();
    h.at(100, Input::BondsUnread);
    h.at(10_000, Input::Pairing(true));
    h.up(11_000, first(), 1);
    h.encrypted(11_200, first());
    h.ops.clear();
    h.run_to(20_000);
    assert!(!h.took().contains(&"Disconnect".to_owned()));
    h.at(20_000, Input::Bonds { kept: 1 });
    assert!(h.took().contains(&"Disconnect".to_owned()));
}

/// A read that fails after one succeeded leaves the count standing, and is asked again after the
/// backoff: a phone's pairing on a watch that kept no bond locks it once a read succeeds.
#[test]
fn a_failed_read_after_a_good_one_is_asked_again() {
    let mut h = Harness::bonded(1);
    h.at(10_000, Input::BondsUnread);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec![], Some(Admits::Bonded), Admission::Locked));
    assert!(!h.core.bonds_due(h.now));
    assert_eq!(h.core.step(h.now, Input::Tick).next, Some(Instant(11_000)));
    let mut h = Harness::bonded(0);
    h.up(10_000, first(), 1);
    h.radio(10_500, RadioEvent::Pairing(PairingEvent { link: first(), step: PairingStep::Complete }));
    h.ops.clear();
    h.at(11_000, Input::BondsUnread);
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec![], Some(Admits::Anyone), Admission::Open { left: None }), "the count stands");
    h.run_to(12_000);
    assert!(h.core.bonds_due(h.now));
    h.at(12_000, Input::Bonds { kept: 1 });
    assert_eq!((h.took(), h.admits(), h.pairing()), (vec!["stop".to_owned(), "whitelist".to_owned(), "resolve".to_owned(), "advertise bonded".to_owned()], Some(Admits::Bonded), Admission::Locked));
    assert!(!h.core.bonds_due(Instant(600_000)), "no read is asked again");
    // A read that succeeds within the backoff leaves no alarm for it.
    let mut h = Harness::new();
    h.at(100, Input::BondsUnread);
    h.at(500, Input::Bonds { kept: 0 });
    assert_eq!(h.core.step(h.now, Input::Tick).next, None);
}

/// Each start of the chip asks for the bonds again, the count read before standing meanwhile, and
/// a read that fails then backs off afresh.
#[test]
fn each_start_asks_for_the_bonds_again() {
    let mut h = Harness::new();
    h.at(100, Input::BondsUnread);
    h.at(1_100, Input::BondsUnread);
    h.at(3_100, Input::Bonds { kept: 1 });
    assert!(!h.core.bonds_due(h.now));
    h.radio(10_000, RadioEvent::ChipReset(ResetCause::Watchdog));
    h.start();
    assert!(h.core.bonds_due(h.now));
    assert_eq!(h.admits(), Some(Admits::Bonded), "the count stands");
    h.at(10_100, Input::BondsUnread);
    assert_eq!((h.admits(), h.pairing()), (Some(Admits::Bonded), Admission::Locked));
    assert_eq!(h.core.step(h.now, Input::Tick).next, Some(Instant(11_100)), "the backoff starts again");
    h.at(11_100, Input::Bonds { kept: 1 });
    assert!(!h.core.bonds_due(h.now));
}

/// The bonds are read once the chip is up, not before.
#[test]
fn the_bonds_are_due_once_the_chip_is_up() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    assert!(!core.bonds_due(Instant(0)));
    let _ = core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    assert!(!core.bonds_due(Instant(0)), "starting");
    let id = core.state.chip.starting().unwrap();
    let _ = core.step(Instant(0), Input::Started(id, Ok(INFO)));
    assert!(core.bonds_due(Instant(0)));
}

/// The chip that refuses directed advertising advertises to every bonded central, within a
/// second, for as long as it takes: no more silence, and no restart.
#[test]
fn a_chip_that_refuses_directed_advertising_takes_no_turns() {
    use FailureKind::{Busy, ModeExclusion, NotTaken, Timeout, Unknown};
    for kind in [Busy, ModeExclusion, NotTaken, Timeout, Unknown] {
        let mut h = Harness::bonded(2);
        h.undirected = Some(kind);
        h.known_up(1_000);
        h.down(LEFT, first());
        h.run_to(LEFT + 1_000);
        let tried = h.took().iter().filter(|op| *op == "advertise to 7").count();
        assert_eq!((tried, h.admits(), h.core.takes_turns(h.now)), (1, Some(Admits::Bonded), false), "{kind:?}");
        h.run_to(LEFT + 20 * ROUND);
        assert_eq!((h.took(), h.core.counters.resets), (vec![], 0), "{kind:?}");
    }
}

/// The turns go on past the 49 days that milliseconds in 32 bits hold.
#[test]
fn the_turns_go_on_for_months() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    let from = LEFT + 1_000_000 * ROUND;
    h.at(from, Input::Tick);
    for (at, one) in [(0, true), (TURN - 1, true), (TURN, false), (ROUND - 1, false), (ROUND, true)] {
        h.run_to(from + at);
        assert_eq!(matches!(h.admits(), Some(Admits::One(_))), one, "{at}");
    }
}

/// The phone's own link may be among the events lost, and directed advertising would end it.
#[test]
fn lost_events_end_the_turns() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.run_to(LEFT + ROUND - 100);
    h.ops.clear();
    h.radio(LEFT + ROUND - 50, RadioEvent::EventsLost(Lost::Driver));
    h.run_to(LEFT + 3 * ROUND);
    assert_eq!((h.took(), h.admits()), (vec![], Some(Admits::Bonded)));
}

/// The bond of the phone waited for, or of one linked, may be the one gone that the read would show.
#[test]
fn a_failed_read_of_the_bonds_ends_the_turns() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.ops.clear();
    h.at(4_000, Input::BondsUnread);
    assert_eq!((h.took(), h.admits()), (vec!["stop".to_owned(), "advertise bonded".into()], Some(Admits::Bonded)));

    let mut h = Harness::bonded(2);
    h.known_up(1_000);
    h.at(1_500, Input::BondsUnread);
    h.down(LEFT, first());
    h.run_to(LEFT + 2 * ROUND);
    assert!(!h.took().contains(&"advertise to 7".to_owned()));
}

/// The chip refuses the stop at a turn's end once the phone has connected, and says so of the
/// phone after: the core waits for that rather than restart the chip under the link.
#[test]
fn a_phone_that_connects_as_its_turn_ends_keeps_its_link() {
    let mut h = left_by(AddrKind::PUBLIC, 7);
    h.now = Instant(LEFT + TURN);
    assert_eq!(h.core.step(h.now, Input::Tick).op, Some(Op::Advertise(None)));
    let out = h.core.step(h.now, Input::Submitted(Err(Failure { kind: FailureKind::ModeExclusion, native: 0x46 })));
    assert_eq!((out.op, out.chip), (None, None));
    h.ops.clear();
    h.known_up(LEFT + TURN + 5);
    h.run_to(LEFT + TURN + 5_000);
    assert_eq!((h.core.state.phones.any(), h.core.counters.resets), (true, 0));
    h.down(LEFT + 2 * ROUND, first());
    assert!(h.took().contains(&"advertise to 7".to_owned()));
}

/// So too when what ends its turn early is events lost, or a read of the bonds that failed.
#[test]
fn a_phone_that_connects_as_its_turn_is_cut_short_keeps_its_link() {
    for cut in [Input::Radio(RadioEvent::EventsLost(Lost::Driver)), Input::BondsUnread] {
        let mut h = left_by(AddrKind::PUBLIC, 7);
        h.now = Instant(LEFT + 3_000);
        assert_eq!(h.core.step(h.now, cut).op, Some(Op::Advertise(None)), "{cut:?}");
        let out = h.core.step(h.now, Input::Submitted(Err(Failure { kind: FailureKind::ModeExclusion, native: 0x46 })));
        assert_eq!((out.op, out.chip), (None, None), "{cut:?}");
    }
}

/// While resolving the bonded centrals' addresses is still owed, every one of them is advertised to.
#[test]
fn the_turns_wait_for_private_addresses_to_be_resolved() {
    let mut h = Harness::bonded(2);
    h.known_up(1_000);
    h.unresolved = Some(FailureKind::Busy);
    h.at(1_500, Input::Bonds { kept: 2 });
    h.down(LEFT, first());
    h.run_to(LEFT + ROUND);
    assert!(!h.took().contains(&"advertise to 7".to_owned()));
    assert_eq!((h.admits(), h.core.takes_turns(h.now)), (Some(Admits::Bonded), false));
    h.unresolved = None;
    h.run_to(LEFT + 6 * ROUND);
    assert!(h.took().contains(&"advertise to 7".to_owned()) && h.core.takes_turns(h.now));
}
