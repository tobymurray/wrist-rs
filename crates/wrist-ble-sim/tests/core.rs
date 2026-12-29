//! `Core::step` driven input by input.

use wrist_ble::{
    AddrKind, BdAddr, BluetoothUuid, ConnHandle, Duration, Instant, LeConnRole, LinkParams, Millis, Op, OpId, PairingEvent, PairingStep,
    PeerAddr, RadioEvent, Reason,
};
use wrist_ble::Lost;
use wrist_ble::policy::engine::{Core, Input, Outputs};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, Want};
use wrist_ble::policy::peripheral::{Stage, StopReason, GIVE_UP};
use wrist_ble::policy::phone::{PhoneLink, ASK_TO_PAIR_AFTER, NUMERIC_DEADLINE, PAIRING_OUTCOME};
use wrist_ble::policy::profile::{Cadence, Contact, Kind, Profile, Reading, SecurityNeed, Silence};
use wrist_ble::policy::status::{status, PeerState, PhoneStatus};
use wrist_bluenrg2::INFO;
use wrist_bluenrg2::{Scheduler, CAPABILITIES};
use wrist_bluenrg2::shadow::menu::MENU;

fn hr(data: &[u8]) -> Option<Reading> {
    data.get(1).map(|&v| Reading { value: u16::from(v), contact: Contact::Detected })
}

static HR: Profile = Profile {
    kind: Kind::HeartRate,
    service: BluetoothUuid::from_u16(0x180D),
    subscribe: &[BluetoothUuid::from_u16(0x2A37)],
    security: SecurityNeed::None,
    cadence: Cadence::Every(Millis::secs(1)),
    silence: Silence::Fault,
    unit: "bpm",
    quiet: Millis::secs(5),
    stale: Millis::secs(30),
    parse: hr,
};

const PHONE: LinkParams = LinkParams { interval: Duration::from_u16(24), latency: 0, timeout: Duration::from_u16(500) };

fn strap() -> PeerAddr {
    PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) }
}

fn phone_addr() -> PeerAddr {
    PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([9, 9, 9, 9, 9, 0xC0]) }
}

/// Answers every operation as accepted at once, and every start as ready.
struct Harness {
    core: Core<'static>,
    now: Instant,
    ops: Vec<Op>,
    next_id: u16,
}

impl Harness {
    fn new(goals: Goals) -> Self {
        let mut h = Self { core: Core::new(&CAPABILITIES, &Scheduler, &MENU), now: Instant(0), ops: Vec::new(), next_id: 1 };
        h.step(Input::Goals(goals));
        let up = started(&h.core);
        h.step(up);
        h
    }

    fn step(&mut self, input: Input) -> Outputs {
        let out = self.core.step(self.now, input);
        if let Some(op) = out.op {
            self.ops.push(op);
            let id = OpId(self.next_id);
            self.next_id += 1;
            self.step(Input::Submitted(Ok(id)));
            if matches!(op, Op::Advertise(_)) {
                self.step(Input::Radio(RadioEvent::Done(id, Ok(wrist_ble::Outcome::Done))));
            }
        }
        out
    }

    fn at(&mut self, ms: u64, input: Input) -> Outputs {
        self.now = Instant(ms);
        self.step(input)
    }

    fn next(&mut self) -> Option<Instant> {
        self.core.step(self.now, Input::Tick).next
    }
}

/// The answer to the start in flight: the chip up.
fn started(core: &Core<'_>) -> Input {
    Input::Started(core.state.chip.starting().expect("a start in flight"), Ok(INFO))
}

fn phone_up(h: &mut Harness, ms: u64, link: ConnHandle) {
    h.at(ms, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) }));
}

#[test]
fn the_deadline_announces_securing_turning_unsecured() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 1_000, link);
    h.at(1_200, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Complete })));
    assert_eq!(status(&h.core.state, h.now).phone, PhoneStatus::Securing);
    let next = h.next().unwrap();
    assert!(next <= Instant(1_000) + ASK_TO_PAIR_AFTER + Millis(1), "{next:?}");
    h.at(next.0, Input::Tick);
    let mut t = next;
    while status(&h.core.state, t).phone == PhoneStatus::Securing {
        let next = h.next().unwrap();
        assert!(next > t, "{next:?} at {t:?}");
        t = next;
        h.at(t.0, Input::Tick);
    }
    assert!(t.since(Instant(1_000) + ASK_TO_PAIR_AFTER) <= Millis(1), "{t:?}");
}

/// Advertising refused for want of resources backs off, and the core wakes to show the phone
/// unreachable.
#[test]
fn the_deadline_announces_the_phone_turning_unreachable() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    let out = core.step(Instant(0), started(&core));
    assert!(matches!(out.op, Some(Op::Advertise(Some(_)))));
    let busy = wrist_ble::Failure { kind: wrist_ble::FailureKind::Busy, native: 0x0C };
    let mut now = Instant(0);
    let mut out = core.step(now, Input::Submitted(Err(busy)));
    while matches!(status(&core.state, now).phone, PhoneStatus::Discoverable { .. }) {
        now = out.next.unwrap();
        out = core.step(now, Input::Tick);
        if out.op.is_some() {
            out = core.step(now, Input::Submitted(Err(busy)));
        }
    }
    assert!(matches!(status(&core.state, now).phone, PhoneStatus::Unreachable { .. }));
    assert_eq!(now, Instant(3_001));
}

#[test]
fn the_deadline_counts_the_pairing_down_each_second() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 0, link);
    h.at(500, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(123_456)) })));
    let mut marks = Vec::new();
    for _ in 0..3 {
        let t = h.next().unwrap();
        marks.push(t.0);
        h.at(t.0, Input::Tick);
    }
    assert_eq!(marks, [1_500, 2_500, 3_500]);
    let PhoneStatus::Pairing { left, .. } = status(&h.core.state, Instant(3_500)).phone else { panic!() };
    assert_eq!(left, Millis(NUMERIC_DEADLINE.0 - 3_000));
}

/// The driver's passkey reaches the chip as the core's operation.
#[test]
fn a_passkey_wanted_is_given_by_the_core() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 0, link);
    h.at(1_000, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::PasskeyWanted })));
    let key = wrist_ble::SixDigits::from_low_digits(913_004);
    h.at(1_100, Input::Passkey(link, key));
    assert_eq!(h.ops.last(), Some(&Op::Passkey(link, key)));
}

/// A comparison whose outcome was lost with other events, then found encrypted by the resync:
/// the page asks nothing, Select is the radio's switch again, and an answer is not passed on.
#[test]
fn a_resync_that_finds_the_link_encrypted_ends_the_comparisons_question() {
    use wrist_display::glass::pages::{compose_bluetooth, Bluetooth, ATKINSON, EN_GB};
    use wrist_logic::pages::{action, Action, Kind, LogicalButton, Page, Press};
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 0, link);
    let value = wrist_ble::SixDigits::from_low_digits(42_517);
    h.at(1_000, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Numeric(value) })));
    let select = Press { button: LogicalButton::Select, long: false };
    let page = |h: &Harness| {
        let phone = status(&h.core.state, h.now).phone;
        let (glass, _) = compose_bluetooth(&Bluetooth { phone, bonded: Some(1), key: None, retry: None, pairing: wrist_display::glass::pages::Admission::Open }, &EN_GB, &ATKINSON);
        (glass.lines().map(|l| l.text().to_owned()).collect::<Vec<_>>(), action(Page::Bluetooth, select, phone.ask(), Kind::default(), false))
    };
    let (asked, press) = page(&h);
    assert!(asked.iter().any(|t| t == "042517") && asked.iter().any(|t| t == "select: it matches"), "{asked:?}");
    assert_eq!(press, Some(Action::Compare(value, true)));
    h.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(2_000, Input::Snapshot(Ok(snapshot_with(link, Some(true)))));
    assert_eq!(status(&h.core.state, h.now).phone, PhoneStatus::Connected);
    let (shown, press) = page(&h);
    assert!(!shown.iter().any(|t| t == "042517" || t == "select: it matches"), "{shown:?}");
    assert_eq!(press, Some(Action::ToggleBluetooth));
    let ops = h.ops.len();
    h.at(3_000, Input::Answer(value, true));
    assert_eq!(h.ops[ops..], [], "a stale answer reached the chip");
}

/// The watch's pages over the core, as the firmware drives them: a pass of the display, and a
/// press of Select.
struct Pages {
    nav: wrist_logic::pages::Nav,
}

impl Pages {
    fn new() -> Self {
        Self { nav: wrist_logic::pages::Nav::with(&wrist_logic::pages::Page::ALL) }
    }

    /// Each link's pairing, as the firmware gives the pages it.
    fn pairing(h: &Harness) -> wrist_logic::pages::Pairings {
        wrist_logic::pages::Pairings::of(status(&h.core.state, h.now).links)
    }

    /// The display's pass at the harness's time: the Bluetooth page's lines, and whether it has
    /// its switch.
    fn pass(&mut self, h: &Harness) -> (Vec<String>, bool) {
        use wrist_display::glass::pages::{compose_bluetooth, compose_bluetooth_withheld, Bluetooth, ATKINSON, EN_GB};
        use wrist_logic::pages::{held, Page};
        let pairing = Self::pairing(h);
        if let Some(page) = held(pairing.ask(), false, false) {
            self.nav.show(page, h.now.0);
        }
        self.nav.tick(h.now.0, pairing, None);
        assert_eq!(self.nav.page(), Page::Bluetooth);
        let bt = Bluetooth { phone: status(&h.core.state, h.now).phone, bonded: Some(1), key: None, retry: None, pairing: wrist_display::glass::pages::Admission::Open };
        let (glass, _) = match self.nav.withheld(h.now.0) {
            Some(why) => compose_bluetooth_withheld(&bt, why, &EN_GB, &ATKINSON),
            None => compose_bluetooth(&bt, &EN_GB, &ATKINSON),
        };
        (glass.lines().map(|l| l.text().to_owned()).collect(), glass.switch().is_some())
    }

    /// A Select made and let go at `ms`.
    fn select(&mut self, h: &mut Harness, ms: u64) -> Option<wrist_logic::pages::Action> {
        use wrist_logic::pages::{LogicalButton, Press};
        h.now = Instant(ms);
        self.nav.pressed(Press { button: LogicalButton::Select, long: false }, ms, ms, Self::pairing(h), None, false).action
    }

    /// The wearer's yes at `ms` to digits already drawn: the page takes it and the core is given
    /// it. The pairing is then the other device's to finish, which no test may take as done.
    fn yes(&mut self, h: &mut Harness, ms: u64, value: wrist_ble::SixDigits) {
        assert_eq!(self.select(h, ms), Some(wrist_logic::pages::Action::Compare(value, true)));
        h.at(ms, Input::Answer(value, true));
        assert_eq!(Self::pairing(h), wrist_logic::pages::Pairing::Waiting.into());
        let (lines, switch) = self.pass(h);
        assert!(!switch && lines.len() == 3 && lines[1].ends_with("pairing"), "{lines:?}");
    }
}

fn comparing(link: ConnHandle, value: wrist_ble::SixDigits) -> (Harness, Pages) {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    phone_up(&mut h, 0, link);
    h.at(1_000, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Numeric(value) })));
    let mut pages = Pages::new();
    let (lines, switch) = pages.pass(&h);
    assert!(!switch && lines.iter().any(|l| l == "select: it matches") && pages.nav.comparing(), "{lines:?}");
    (h, pages)
}

/// A pairing as a watch logged it: the wearer's yes, the computer's own dialog left 3.5 s, the
/// link encrypted, and a Select 0.8 s after. The switch is back only 2 s after the pairing ends.
#[test]
fn a_select_just_after_the_other_device_finishes_the_pairing_is_not_the_switch() {
    use wrist_logic::pages::{Action, SETTLE_MS};
    let (link, value) = (ConnHandle::new(0x801), wrist_ble::SixDigits::from_low_digits(42_517));
    let (mut h, mut pages) = comparing(link, value);
    let answered = 1_000 + 4_366;
    pages.yes(&mut h, answered, value);
    assert!(!pages.nav.comparing(), "the light is let go at the answer");
    for after in [1_000, SETTLE_MS, 3_000] {
        assert_eq!(pages.select(&mut h, answered + after), None, "{after} ms after the answer");
        h.at(answered + after, Input::Tick);
        let (lines, switch) = pages.pass(&h);
        assert!(!switch && lines.len() == 3 && lines[1].ends_with("pairing"), "{lines:?}");
    }
    let encrypted = answered + 3_516;
    h.at(encrypted, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
    h.at(encrypted + 123, Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Complete })));
    let (lines, switch) = pages.pass(&h);
    assert!(!switch && lines[1] == "pairing over" && lines[2].ends_with("secure link") && lines[3] == "1 bonded", "{lines:?}");
    assert_eq!(pages.select(&mut h, encrypted + 797), None);
    assert_eq!(pages.select(&mut h, encrypted + 123 + SETTLE_MS - 1), None);
    h.at(encrypted + 123 + SETTLE_MS, Input::Tick);
    let (lines, switch) = pages.pass(&h);
    assert!(switch && lines.len() == 3 && lines[1].ends_with("secure link"), "{lines:?}");
    assert_eq!(pages.select(&mut h, encrypted + 123 + SETTLE_MS), Some(Action::ToggleBluetooth));
}

/// However a compared pairing ends, at once or long after its answer: the light is held while
/// the digits are up; the page has no switch from then until 2 s after the pairing's end, and
/// says the pairing is over only once it is; Select throws no switch meanwhile; the page's word
/// for the link is the core's throughout.
#[test]
fn a_compared_pairing_leaves_the_switch_alone_until_it_has_ended_and_settled() {
    use wrist_logic::pages::{Action, Withheld, READ_MS, SETTLE_MS};
    let link = ConnHandle::new(0x801);
    let value = wrist_ble::SixDigits::from_low_digits(42_517);
    let pairing = |step| Input::Radio(RadioEvent::Pairing(PairingEvent { link, step }));
    let unanswered = 1_000 + u64::from(NUMERIC_DEADLINE.0) + 1;
    let yes = 1_000 + READ_MS;
    // Each: whether the wearer says yes, what happens after and when, the last ending the
    // pairing, and the link's word then.
    for (ending, says_yes, steps, word) in [
        ("it matches, the link encrypted later", true, vec![(yes + 3_500, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }))], "secure link"),
        ("it matches, the other device slow to its limit", true, vec![(yes + 25_000, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }))], "secure link"),
        ("it matches, then the other device fails", true, vec![(yes + 3_500, pairing(PairingStep::Failed(None)))], "connecting"),
        ("it matches, then the link drops", true, vec![(yes + 3_500, Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }))], "discoverable"),
        ("it matches, then nothing more", true, vec![(yes + u64::from(PAIRING_OUTCOME.0) + 1, Input::Tick)], "connecting"),
        ("no match, the chip's failure later", false, vec![(yes, Input::Answer(value, false)), (yes + 400, pairing(PairingStep::Failed(None)))], "connecting"),
        ("the phone gives up", false, vec![(15_000, pairing(PairingStep::Failed(None)))], "connecting"),
        ("the chip times out", false, vec![(15_000, pairing(PairingStep::TimedOut))], "connecting"),
        ("the link drops", false, vec![(15_000, Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }))], "discoverable"),
        ("no answer, the chip's timeout later", false, vec![(unanswered, Input::Tick), (unanswered + 2_000, pairing(PairingStep::TimedOut))], "connecting"),
    ] {
        let (mut h, mut pages) = comparing(link, value);
        if says_yes {
            pages.yes(&mut h, yes, value);
        }
        let (ends, _) = *steps.last().unwrap();
        for (at, input) in steps {
            if at < ends {
                h.at(at, input);
                let (lines, switch) = pages.pass(&h);
                assert_eq!((pages.nav.withheld(at), pages.nav.comparing(), switch), (Some(Withheld::Finishing), false, false), "{ending}");
                assert!(lines.len() == 3 && lines[1].ends_with("pairing"), "{ending}: {lines:?}");
            } else {
                // The switch is still withheld a moment before the end, however long that took.
                if !pages.nav.comparing() {
                    assert_eq!(pages.select(&mut h, ends - 1), None, "{ending}");
                }
                h.at(ends, input);
            }
        }
        let (lines, switch) = pages.pass(&h);
        assert_eq!((pages.nav.withheld(ends), pages.nav.comparing(), switch), (Some(Withheld::Over), false, false), "{ending}");
        assert!(lines[1] == "pairing over" && lines[2].ends_with(word) && lines[3] == "1 bonded" && lines.len() == 4, "{ending}: {lines:?}");
        assert_eq!(pages.select(&mut h, ends + SETTLE_MS - 1), None, "{ending}");
        h.at(ends + SETTLE_MS, Input::Tick);
        let (lines, switch) = pages.pass(&h);
        assert!(switch && lines.len() == 3, "{ending}: {lines:?}");
        assert_eq!(pages.select(&mut h, ends + SETTLE_MS), Some(Action::ToggleBluetooth), "{ending}");
    }
}

/// A pairing compared on one link, the other phone's link already up: the switch is withheld
/// until that pairing ends, however the other link reads meanwhile, and whichever slot it is in.
#[test]
fn another_phones_link_neither_ends_nor_prolongs_a_compared_pairings_hold() {
    use wrist_logic::pages::{Action, Withheld, READ_MS, SETTLE_MS};
    let (first, second) = (ConnHandle::new(0x801), ConnHandle::new(0x802));
    let (theirs, ours) = (wrist_ble::SixDigits::from_low_digits(111_111), wrist_ble::SixDigits::from_low_digits(42_517));
    let numeric = |link, value| Input::Radio(RadioEvent::Pairing(PairingEvent { link, step: PairingStep::Numeric(value) }));
    // Each: the other link, up first and secure or answered at the console and still pairing;
    // and whether the compared link is the first or the second.
    for (other, secure, compared_second) in [(first, true, true), (second, true, false), (first, false, true), (second, false, false)] {
        let pairing = if compared_second { second } else { first };
        let case = format!("other secure {secure}, compared in the {} slot", if compared_second { "second" } else { "first" });
        let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
        let mut pages = Pages::new();
        for (ms, link) in [(0, first), (200, second)] {
            phone_up(&mut h, ms, link);
            if link != other {
                continue;
            }
            if secure {
                h.at(ms + 100, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
            } else {
                h.at(ms + 50, numeric(link, theirs));
                h.at(ms + 100, Input::Answer(theirs, true));
            }
        }
        h.at(1_000, numeric(pairing, ours));
        let (_, switch) = pages.pass(&h);
        assert!(!switch && pages.nav.comparing(), "{case}");
        let yes = 1_000 + READ_MS;
        assert_eq!(pages.select(&mut h, yes), Some(Action::Compare(ours, true)), "{case}");
        h.at(yes, Input::Answer(ours, true));
        for after in [1_000, SETTLE_MS + 1_000] {
            h.at(yes + after, Input::Tick);
            let (_, switch) = pages.pass(&h);
            assert_eq!((pages.nav.withheld(yes + after), switch), (Some(Withheld::Finishing), false), "{case}, {after} ms after the yes");
            assert_eq!(pages.select(&mut h, yes + after), None, "{case}");
        }
        // Ours ends, failed, while the other's link still reads as it did.
        let ends = yes + 3_500;
        h.at(ends, Input::Radio(RadioEvent::Pairing(PairingEvent { link: pairing, step: PairingStep::Failed(None) })));
        let (_, switch) = pages.pass(&h);
        assert_eq!((pages.nav.withheld(ends), switch), (Some(Withheld::Over), false), "{case}");
        h.at(ends + SETTLE_MS, Input::Tick);
        let (_, switch) = pages.pass(&h);
        assert!(switch, "{case}");
        assert_eq!(pages.select(&mut h, ends + SETTLE_MS), Some(Action::ToggleBluetooth), "{case}");
    }
}

/// A tap while the link is still being dropped towards a stop shows as looking at once, and the
/// search starts when the link is down.
#[test]
fn tap_to_retry_works_while_the_link_drops() {
    let goals = Goals { radio_on: true, peripherals: [Some(Want { profile: &HR, peer: strap(), priority: 0 }), None, None], ..Goals::OFF };
    let mut h = Harness::new(goals);
    let link = ConnHandle::new(0x802);
    h.at(1_000, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Central, peer: strap(), params: Some(PHONE) }));
    let give_up = u64::from(GIVE_UP.0) + 10;
    h.at(give_up, Input::Tick);
    let machine = |h: &Harness| h.core.state.peers[0].unwrap().machine;
    assert!(matches!(machine(&h).stage, Stage::Dropping { link: l, .. } if l == link), "{:?}", machine(&h));
    assert_eq!(h.ops.last(), Some(&Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    h.at(give_up + 100, Input::Retry(0));
    assert!(matches!(status(&h.core.state, h.now).peers[0].unwrap().state, PeerState::Finding { .. }));
    h.at(give_up + 200, Input::Radio(RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }));
    let m = machine(&h);
    assert!(matches!(m.stage, Stage::Seeking { .. }), "{m:?}");
    assert_eq!((m.chosen_at, m.attempts), (Instant(give_up + 100), 1));
    assert!(matches!(status(&h.core.state, h.now).peers[0].unwrap().state, PeerState::Finding { .. }));
    // A tap with nothing stopped is not kept for a later stop.
    h.at(give_up + 300, Input::Retry(0));
    let stopped = Instant(give_up + 100) + GIVE_UP + Millis(10);
    h.at(stopped.0, Input::Tick);
    assert_eq!(machine(&h).stage, Stage::Stopped(StopReason::NotFound));
}

/// While a stopped strap's link is still going down, the core, the status and the picker all call
/// it stopped: `try again` is offered, the retry is taken, and the strap is sought once, when the
/// link is down.
#[test]
fn a_strap_dropping_towards_a_stop_is_stopped_to_all_and_retried_once() {
    use wrist_logic::picker::{ChosenRow, Name, Picker};
    let goals = Goals { radio_on: true, peripherals: [Some(Want { profile: &HR, peer: strap(), priority: 0 }), None, None], ..Goals::OFF };
    let mut h = Harness::new(goals);
    let link = ConnHandle::new(0x804);
    h.at(1_000, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Central, peer: strap(), params: Some(PHONE) }));
    let give_up = u64::from(GIVE_UP.0) + 10;
    h.at(give_up, Input::Tick);
    let stage = h.core.state.peers[0].unwrap().machine.stage;
    assert!(matches!(stage, Stage::Dropping { link: l, .. } if l == link), "{stage:?}");
    assert_eq!(stage.stopped(), Some(StopReason::KeptDropping));
    assert_eq!(status(&h.core.state, h.now).peers[0].unwrap().state, PeerState::Stopped(StopReason::KeptDropping));
    let mut picker = Picker::open();
    picker.follow(Some((0u8, Name::default())), stage.stopped().is_some());
    assert!(picker.chosen_rows().contains(&ChosenRow::TryAgain));
    h.ops.clear();
    h.at(give_up + 100, Input::Retry(0));
    assert_eq!(h.core.state.peers[0].unwrap().machine.stage.stopped(), None);
    assert!(!h.ops.iter().any(|o| matches!(o, Op::Connect(..))), "sought before the link is down: {:?}", h.ops);
    h.at(give_up + 200, Input::Radio(RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }));
    assert_eq!(h.ops.iter().filter(|o| matches!(o, Op::Connect(..))).count(), 1, "{:?}", h.ops);
    assert!(matches!(h.core.state.peers[0].unwrap().machine.stage, Stage::Seeking { .. }));
}

#[test]
fn a_retried_strap_is_sought_at_once_as_a_chosen_one_is() {
    for power in [Power::Cable, Power::Battery] {
        let alone = Goals { radio_on: true, power, ..Goals::OFF };
        let mut h = Harness::new(alone);
        h.ops.clear();
        h.at(1_000, Input::Goals(Goals { peripherals: [Some(Want { profile: &HR, peer: strap(), priority: 0 }), None, None], ..alone }));
        let chosen = std::mem::take(&mut h.ops);
        assert!(matches!(chosen.last(), Some(Op::Connect(..))), "{chosen:?}");
        let stopped = 1_000 + u64::from(GIVE_UP.0);
        while h.now < Instant(stopped) {
            let next = h.next().unwrap();
            assert!(next > h.now, "asked to wake at {next:?}, not after {:?}", h.now);
            h.at(next.0, Input::Tick);
        }
        assert_eq!(h.core.state.peers[0].unwrap().machine.stage, Stage::Stopped(StopReason::NotFound));
        h.ops.clear();
        h.at(stopped + 1_000, Input::Retry(0));
        assert_eq!(h.ops, chosen, "{power:?}");
    }
}

#[test]
fn a_peers_parameter_request_is_refused_and_said_so() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x803);
    let range = wrist_ble::ParamRange { interval_min: Duration::from_u16(80), interval_max: Duration::from_u16(160), latency: 0, timeout: Duration::from_u16(600) };
    let out = h.at(100, Input::Radio(RadioEvent::PeerParamRequest { link, range }));
    assert_eq!(out.tell[0], Some(wrist_ble::policy::engine::Tell::RefusedPeerRequest(link)));
    assert_eq!(h.ops.last(), Some(&Op::AnswerParamRequest(link, None)));
    assert_eq!(h.core.counters.refused_peer_requests, 1);
}

#[test]
fn a_chip_that_never_comes_up_is_reset_within_its_budget() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let out = core.step(Instant(0), Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
    let next = out.next.unwrap();
    let out = core.step(next, Input::Tick);
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
}

#[test]
fn a_chip_that_never_comes_up_is_started_once_an_hour_after_its_fault() {
    use wrist_ble::policy::chip::{Action, FAULT_RETRY, RESETS_PER_HOUR};
    let start_within = CAPABILITIES.start_within;
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let mut now = Instant(0);
    let mut out = core.step(now, Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    let mut starts = Vec::new();
    while now < Instant(4 * 3_600_000) {
        if matches!(out.chip, Some(Action::Start(_))) {
            starts.push(now);
        }
        assert!(out.next.is_some_and(|t| t > now), "{:?} at {now:?}", out.next);
        now = out.next.unwrap();
        out = core.step(now, Input::Tick);
    }
    let (budget, hourly) = starts.split_at(RESETS_PER_HOUR + 1);
    assert_eq!(budget.last(), Some(&(Instant(0) + start_within + start_within + start_within)), "{starts:?}");
    assert_eq!(hourly.len(), 3, "{starts:?}");
    assert!(hourly.windows(2).all(|w| w[1].since(w[0]) == FAULT_RETRY + start_within), "{starts:?}");
}

/// A starting chip's first event is its ready one, so events lost while it starts mean the start
/// failed: it is reset at once, not left silent until the start's deadline.
#[test]
fn events_lost_while_the_chip_starts_reset_it_at_once() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let out = core.step(Instant(0), Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
    let out = core.step(Instant(100), Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
}

fn done(id: u16) -> Input {
    Input::Radio(RadioEvent::Done(OpId(id), Ok(wrist_ble::Outcome::Done)))
}

/// A core advertising on battery, then asked to advertise at the cable interval: the stop
/// (`OpId(2)`) done, and the start at the new interval accepted as `OpId(3)`.
fn retiming_advertising() -> Core<'static> {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    core.step(Instant(0), started(&core));
    core.step(Instant(0), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(1), done(1));
    let out = core.step(Instant(1_000), Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    assert!(matches!(out.op, Some(Op::Advertise(None))), "{out:?}");
    core.step(Instant(1_000), Input::Submitted(Ok(OpId(2))));
    let out = core.step(Instant(1_000), done(2));
    assert!(matches!(out.op, Some(Op::Advertise(Some(_)))), "{out:?}");
    core.step(Instant(1_000), Input::Submitted(Ok(OpId(3))));
    core
}

/// The chip refuses advertising over advertising (HARDWARE.md), so a new interval is a stop
/// and then a start.
#[test]
fn a_new_advertising_interval_is_a_stop_then_a_start() {
    let core = retiming_advertising();
    assert!(matches!(core.pending().map(|p| p.op), Some(Op::Advertise(Some(_)))));
}

fn unanswered_start() -> Core<'static> {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    let out = core.step(Instant(0), started(&core));
    assert!(matches!(out.op, Some(Op::Advertise(Some(_)))), "{out:?}");
    core.step(Instant(0), Input::Submitted(Err(wrist_ble::Failure { kind: wrist_ble::FailureKind::Timeout, native: 0 })));
    core
}

/// The first operation `core` asks for within a minute of `from`, and when.
fn next_op(core: &mut Core<'_>, from: u64) -> Option<(u64, Op)> {
    (1..=60).find_map(|s| core.step(Instant(from + s * 1_000), Input::Tick).op.map(|op| (from + s * 1_000, op)))
}

/// A start the chip never answered may have been taken, so the next is a stop; the chip refusing
/// it for nothing advertising (HARDWARE.md) settles that it wasn't.
#[test]
fn a_start_with_no_answer_is_stopped_before_the_next() {
    let mut core = unanswered_start();
    let (at, next) = next_op(&mut core, 0).expect("nothing more");
    assert_eq!(next, Op::Advertise(None));
    let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x46 };
    let out = core.step(Instant(at), Input::Submitted(Err(refused)));
    assert!(matches!(out.op, Some(Op::Advertise(Some(_)))), "{out:?}");
    assert_eq!(core.counters.divergences, 0);
    // Nothing connectable stopped: the radio has been silent since the chip came up.
    assert_eq!(core.state.silent_since, Instant(0));
}

/// A phone's link or the chip's reset ends whatever advertising there was.
#[test]
fn a_link_or_a_reset_settles_a_start_with_no_answer() {
    let mut core = unanswered_start();
    let link = ConnHandle::new(0x801);
    core.step(Instant(10), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) }));
    assert!(!matches!(next_op(&mut core, 10), Some((_, Op::Advertise(None)))));
    let mut core = unanswered_start();
    core.step(Instant(10), Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::Watchdog)));
    let out = core.step(Instant(20), started(&core));
    assert!(matches!(out.op, Some(Op::Advertise(Some(_)))), "{out:?}");
}

#[test]
fn a_link_or_a_snapshot_settles_the_stop_for_unrecorded_advertising() {
    for snapshot in [false, true] {
        let mut core = unanswered_start();
        let (at, next) = next_op(&mut core, 0).expect("nothing more");
        assert_eq!(next, Op::Advertise(None));
        let ended = if snapshot {
            Input::Snapshot(Ok(wrist_ble::Snapshot { at: Instant(at), links: [None; wrist_ble::MAX_LINKS], advertising: false, scanning: false, initiating: false, anchor: None }))
        } else {
            Input::Radio(RadioEvent::LinkUp { link: ConnHandle::new(0x801), role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) })
        };
        core.step(Instant(at), ended);
        let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x46 };
        let out = core.step(Instant(at), Input::Submitted(Err(refused)));
        assert_eq!((core.counters.divergences, out.tell), (0, [None, None]), "{ended:?}");
    }
}

#[test]
fn a_refused_stop_after_a_snapshot_finds_the_recorded_advertising_is_a_divergence() {
    let hidden = Goals { radio_on: true, phone: wrist_ble::policy::goals::PhoneGoal { discoverable: false, ..Goals::OFF.phone }, ..Goals::OFF };
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    core.step(Instant(0), started(&core));
    core.step(Instant(0), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(1), done(1));
    assert_eq!(core.step(Instant(1_000), Input::Goals(hidden)).op, Some(Op::Advertise(None)));
    core.step(Instant(1_000), Input::Submitted(Err(wrist_ble::Failure { kind: wrist_ble::FailureKind::Timeout, native: 0 })));
    let (at, next) = next_op(&mut core, 1_000).expect("nothing more");
    assert_eq!(next, Op::Advertise(None));
    let s = wrist_ble::Snapshot { at: Instant(at), links: [None; wrist_ble::MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    core.step(Instant(at), Input::Snapshot(Ok(s)));
    let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x46 };
    core.step(Instant(at), Input::Submitted(Err(refused)));
    assert_eq!(core.counters.divergences, 1);
}

#[test]
fn advertising_a_snapshot_finds_unrecorded_is_stopped() {
    let goals = Goals { radio_on: true, phone: wrist_ble::policy::goals::PhoneGoal { discoverable: false, ..Goals::OFF.phone }, ..Goals::OFF };
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(goals));
    assert_eq!(core.step(Instant(0), started(&core)).op, None);
    assert!(core.step(Instant(100), Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let s = wrist_ble::Snapshot { at: Instant(100), links: [None; wrist_ble::MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    let out = core.step(Instant(100), Input::Snapshot(Ok(s)));
    assert_eq!(out.op, Some(Op::Advertise(None)), "{out:?}");
}

fn snapshot_with(link: ConnHandle, encrypted: Option<bool>) -> wrist_ble::Snapshot {
    let mut links = [None; wrist_ble::MAX_LINKS];
    links[0] = Some(wrist_ble::LinkStatus { link, role: LeConnRole::Peripheral, peer: phone_addr(), encrypted });
    wrist_ble::Snapshot { at: Instant(0), links, advertising: false, scanning: false, initiating: false, anchor: None }
}

/// The core advertising, its start answered and done.
fn advertising() -> Core<'static> {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    core.step(Instant(0), started(&core));
    core.step(Instant(0), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(1), done(1));
    assert!(core.state.radio.advertising.is_some());
    core
}

/// A phone link read before a planned stop's refusal, as the driver reads them, leaves the refusal
/// (HARDWARE.md) no divergence, however often.
#[test]
fn a_stop_refused_after_the_phone_connected_is_no_divergence() {
    let hidden = Goals { radio_on: true, phone: PhoneGoal { discoverable: false, ..Goals::OFF.phone }, ..Goals::OFF };
    let mut core = advertising();
    let mut id = 1;
    for n in 0..8u16 {
        let ms = 1_000 + u64::from(n) * 10_000;
        let stop = core.step(Instant(ms), Input::Goals(hidden)).op;
        assert_eq!(stop, Some(Op::Advertise(None)), "{n}");
        let link = ConnHandle::new(0x801 + n);
        core.step(Instant(ms), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) }));
        let refused = wrist_bluenrg2::ops::refused(&Op::Advertise(None), None, bluenrg2::BleStatus::NOT_ALLOWED);
        core.step(Instant(ms), Input::Submitted(Err(refused)));
        assert_eq!(core.state.radio.advertising, None);
        core.step(Instant(ms + 1_000), Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }));
        let start = core.step(Instant(ms + 2_000), Input::Goals(Goals { radio_on: true, ..Goals::OFF })).op;
        assert!(matches!(start, Some(Op::Advertise(Some(_)))), "{n}: {start:?}");
        id += 1;
        core.step(Instant(ms + 2_000), Input::Submitted(Ok(OpId(id))));
        core.step(Instant(ms + 2_001), done(id));
    }
    assert_eq!((core.counters.divergences, core.tally.restarts.total()), (0, 0));
}

/// Advertising the chip took after a phone connected, its answer read after the link as the
/// driver reads it, stays recorded.
#[test]
fn advertising_answered_after_the_phone_connects_stays_recorded() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    let start = core.step(Instant(0), started(&core)).op;
    assert!(matches!(start, Some(Op::Advertise(Some(_)))), "{start:?}");
    let link = ConnHandle::new(0x801);
    core.step(Instant(1), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) }));
    core.step(Instant(1), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(2), done(1));
    assert!(core.state.radio.advertising.is_some());
}

#[test]
fn advertising_done_after_the_phone_connects_stays_ended() {
    let mut core = retiming_advertising();
    let link = ConnHandle::new(0x801);
    core.step(Instant(1_001), Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: Some(PHONE) }));
    core.step(Instant(1_001), done(3));
    assert_eq!(core.state.radio.advertising, None);
}

#[test]
fn advertising_done_after_a_resync_finds_the_phone_stays_ended() {
    let mut core = retiming_advertising();
    core.step(Instant(1_001), Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    core.step(Instant(1_002), Input::Snapshot(Ok(snapshot_with(ConnHandle::new(0x801), Some(false)))));
    core.step(Instant(1_003), done(3));
    assert_eq!(core.state.radio.advertising, None);
}

#[test]
fn a_phone_link_without_its_timing_is_up_and_asked_for_its_parameters() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    h.at(1_000, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer: phone_addr(), params: None }));
    assert_eq!(h.core.state.phones.first().map(|l| l.link), Some(link));
    h.at(1_500, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
    assert!(matches!(h.ops.last(), Some(Op::UpdateParams(l, _)) if *l == link), "{:?}", h.ops);
}

#[test]
fn a_phone_link_found_by_resync_is_asked_for_its_parameters() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let old = ConnHandle::new(0x801);
    phone_up(&mut h, 0, old);
    h.at(1_500, Input::Radio(RadioEvent::Encryption { link: old, on: Ok(true) }));
    assert!(matches!(h.ops.last(), Some(Op::UpdateParams(l, _)) if *l == old), "{:?}", h.ops);
    let fits = LinkParams { interval: Duration::from_u16(120), latency: 4, timeout: Duration::from_u16(600) };
    h.at(1_600, Input::Radio(RadioEvent::Params { link: old, result: Ok(fits) }));
    let new = ConnHandle::new(0x802);
    h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(10_000, Input::Snapshot(Ok(snapshot_with(new, Some(false)))));
    // A link the resync found is asked once it is encrypted, as any other.
    h.at(10_500, Input::Radio(RadioEvent::Encryption { link: new, on: Ok(true) }));
    while h.now < Instant(12_000) {
        let next = h.next().unwrap();
        h.at(next.0, Input::Tick);
    }
    assert!(h.ops.iter().any(|op| matches!(op, Op::UpdateParams(l, _) if *l == new)), "{:?}", h.ops);
}

/// A link begun and another ended both behind lost events: the resync gives the new link and its
/// peer, where the old link's peer would otherwise stay.
#[test]
fn a_resync_finds_the_phone_link_and_its_peer() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let old = ConnHandle::new(0x801);
    let other = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) };
    h.at(1_000, Input::Radio(RadioEvent::LinkUp { link: old, role: LeConnRole::Peripheral, peer: other, params: Some(PHONE) }));
    let new = ConnHandle::new(0x802);
    h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(10_000, Input::Snapshot(Ok(snapshot_with(new, Some(false)))));
    let Some(&l) = h.core.state.phones.first() else { panic!("{:?}", h.core.state.phones) };
    assert_eq!((l.link, l.peer), (new, phone_addr()));
}

/// An ask on a link the watch is central of ends with that link's update, where the phone's
/// waits for the central's answer: here the phone's link with its ask on air, which a resync finds
/// is a central link. Another link's update leaves the ask on air.
#[test]
fn a_central_links_ask_ends_with_its_update() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    let other = ConnHandle::new(0x802);
    phone_up(&mut h, 1_000, link);
    h.at(1_500, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
    let asked = |h: &Harness| h.core.pending().is_some_and(|p| matches!(p.op, Op::UpdateParams(l, _) if l == link));
    assert!(asked(&h), "{:?}", h.ops);
    h.at(2_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    let mut s = snapshot_with(link, Some(true));
    s.links[0] = s.links[0].map(|l| wrist_ble::LinkStatus { role: LeConnRole::Central, ..l });
    s.links[1] = s.links[0].map(|l| wrist_ble::LinkStatus { link: other, ..l });
    h.at(2_000, Input::Snapshot(Ok(s)));
    assert_eq!(h.core.state.phones.first().map(|l| l.link), None);
    assert!(asked(&h));
    h.at(2_100, Input::Radio(RadioEvent::Params { link: other, result: Ok(PHONE) }));
    assert!(asked(&h));
    h.at(2_200, Input::Radio(RadioEvent::Params { link, result: Ok(PHONE) }));
    assert!(!asked(&h), "{:?}", h.core.pending());
    // Neither link is a peripheral's, so both are closed.
    assert!(h.ops.iter().any(|op| matches!(op, Op::Disconnect(..))), "{:?}", h.ops);
}

/// A phone link secured and fitting its ask, then found again by a resync as `found`.
fn resynced(found: ConnHandle, encrypted: Option<bool>) -> (Harness, usize) {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let old = ConnHandle::new(0x801);
    phone_up(&mut h, 1_000, old);
    h.at(1_500, Input::Radio(RadioEvent::Encryption { link: old, on: Ok(true) }));
    let fits = LinkParams { interval: Duration::from_u16(120), latency: 4, timeout: Duration::from_u16(600) };
    h.at(1_600, Input::Radio(RadioEvent::ParamsAnswered { link: old, accepted: true }));
    h.at(1_600, Input::Radio(RadioEvent::Params { link: old, result: Ok(fits) }));
    h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    let before = h.ops.len();
    h.at(10_000, Input::Snapshot(Ok(snapshot_with(found, encrypted))));
    (h, before)
}

fn run_to(h: &mut Harness, until: u64) {
    while h.now.0 < until {
        let next = h.next().map_or(until, |t| t.0.max(h.now.0 + 1).min(until));
        h.at(next, Input::Tick);
    }
}

fn asked(ops: &[Op]) -> bool {
    ops.iter().any(|op| matches!(op, Op::UpdateParams(..)))
}

fn asked_to_pair(ops: &[Op]) -> bool {
    ops.iter().any(|op| matches!(op, Op::RequestSecurity(_)))
}

#[test]
fn a_link_a_resync_finds_encrypted_is_asked_and_not_asked_to_pair() {
    for found in [ConnHandle::new(0x801), ConnHandle::new(0x802)] {
        let (mut h, before) = resynced(found, Some(true));
        run_to(&mut h, 70_000);
        assert!(asked(&h.ops[before..]), "{found:?}: {:?}", &h.ops[before..]);
        assert!(!asked_to_pair(&h.ops[before..]), "{found:?}: {:?}", &h.ops[before..]);
    }
}

#[test]
fn a_link_whose_security_a_resync_cannot_tell_is_left_alone_until_an_event_tells() {
    for found in [ConnHandle::new(0x801), ConnHandle::new(0x802)] {
        let (mut h, before) = resynced(found, None);
        run_to(&mut h, 70_000);
        assert!(!asked(&h.ops[before..]), "{found:?}: {:?}", &h.ops[before..]);
        assert!(!asked_to_pair(&h.ops[before..]), "{found:?}: {:?}", &h.ops[before..]);
        h.at(70_000, Input::Radio(RadioEvent::Encryption { link: found, on: Ok(true) }));
        assert!(asked(&h.ops[before..]), "{found:?}: {:?}", &h.ops[before..]);
    }
}

#[test]
fn a_secure_link_a_resync_finds_unencrypted_is_held_and_asked_to_pair() {
    let link = ConnHandle::new(0x801);
    let (mut h, before) = resynced(link, Some(false));
    run_to(&mut h, 10_001 + u64::from(ASK_TO_PAIR_AFTER.0));
    assert!(!asked(&h.ops[before..]), "{:?}", &h.ops[before..]);
    assert_eq!(&h.ops[before..], [Op::RequestSecurity(link)]);
}

/// The chip refuses the security request for good, at submission or as its outcome: the pairing
/// fails at once and the link may be asked for parameters, without the outcome's deadline.
#[test]
fn a_security_request_refused_for_good_fails_the_pairing_at_once() {
    let link = ConnHandle::new(0x801);
    let never = wrist_ble::Failure { kind: wrist_ble::FailureKind::Spent, native: 0x40 };
    let busy = wrist_ble::Failure { kind: wrist_ble::FailureKind::Busy, native: 0x0C };
    for (refusal, fails) in [(Input::Submitted(Err(never)), true), (Input::Submitted(Err(busy)), false), (Input::Radio(RadioEvent::Done(OpId(900), Err(never))), true)] {
        let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
        phone_up(&mut h, 1_000, link);
        let mut now = Instant(1_000);
        let out = (0..100)
            .find_map(|_| {
                now = h.core.step(now, Input::Tick).next.unwrap();
                Some(h.core.step(now, Input::Tick)).filter(|out| out.op.is_some())
            })
            .expect("an operation");
        assert_eq!(out.op, Some(Op::RequestSecurity(link)));
        let refusal = match refusal {
            Input::Radio(RadioEvent::Done(_, r)) => {
                h.core.step(now, Input::Submitted(Ok(OpId(900))));
                Input::Radio(RadioEvent::Done(OpId(900), r))
            }
            r => r,
        };
        h.core.step(now + Millis(10), refusal);
        let open = h.core.state.phones.first().is_some_and(PhoneLink::may_ask_params);
        assert_eq!(open, fails, "{refusal:?}");
    }
}

#[test]
fn a_refusal_the_plan_cannot_avoid_sends_the_chip_to_its_baseline() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    core.step(Instant(0), started(&core));
    core.step(Instant(0), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(1), done(1));
    let hidden = Goals { radio_on: true, phone: wrist_ble::policy::goals::PhoneGoal { discoverable: false, ..Goals::OFF.phone }, ..Goals::OFF };
    let out = core.step(Instant(1_000), Input::Goals(hidden));
    assert_eq!(out.op, Some(Op::Advertise(None)));
    let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x0C };
    let out = core.step(Instant(1_000), Input::Submitted(Err(refused)));
    assert_eq!(out.op, Some(Op::Advertise(None)));
    let out = core.step(Instant(1_000), Input::Submitted(Err(refused)));
    assert!(matches!((out.op, out.chip), (None, Some(wrist_ble::policy::chip::Action::Start(_)))), "{out:?}");
}

#[test]
fn a_refusal_the_retry_gets_past_is_not_held_against_a_later_one() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let shown = Goals { radio_on: true, ..Goals::OFF };
    let hidden = Goals { radio_on: true, phone: wrist_ble::policy::goals::PhoneGoal { discoverable: false, ..Goals::OFF.phone }, ..Goals::OFF };
    let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x0C };
    core.step(Instant(0), Input::Goals(shown));
    core.step(Instant(0), started(&core));
    core.step(Instant(0), Input::Submitted(Ok(OpId(1))));
    core.step(Instant(1), done(1));
    core.step(Instant(1_000), Input::Goals(hidden));
    core.step(Instant(1_000), Input::Submitted(Err(refused)));
    core.step(Instant(1_000), Input::Submitted(Ok(OpId(2))));
    core.step(Instant(1_001), done(2));
    core.step(Instant(3_600_000), Input::Goals(shown));
    core.step(Instant(3_600_000), Input::Submitted(Ok(OpId(3))));
    core.step(Instant(3_600_001), done(3));
    let out = core.step(Instant(7_200_000), Input::Goals(hidden));
    assert_eq!(out.op, Some(Op::Advertise(None)));
    let out = core.step(Instant(7_200_000), Input::Submitted(Err(refused)));
    assert_eq!((out.op, out.chip), (Some(Op::Advertise(None)), None));
}

#[test]
fn a_refusal_before_the_chip_resets_is_forgotten_with_it() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let refused = wrist_ble::Failure { kind: wrist_ble::FailureKind::ModeExclusion, native: 0x0C };
    let busy = wrist_ble::Failure { kind: wrist_ble::FailureKind::Busy, native: 0x0C };
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, power: Power::Cable, phone: PhoneGoal { link: Power::Cable, ..Goals::OFF.phone }, ..Goals::OFF }));
    let first = core.step(Instant(0), started(&core)).op;
    let second = core.step(Instant(0), Input::Submitted(Err(refused))).op;
    assert_ne!(first, second);
    core.step(Instant(0), Input::Submitted(Err(busy)));
    core.step(Instant(5), Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::Watchdog)));
    assert_eq!(core.step(Instant(10), started(&core)).op, first);
    let out = core.step(Instant(10), Input::Submitted(Err(refused)));
    assert_eq!((out.op, out.chip), (second, None));
}

/// The BlueNRG-2 announces a start it was not asked for with the same event as one it was (Linux
/// check 8: the updater entered mid-link, then the chip silent).
#[test]
fn a_chip_starting_again_unasked_is_a_reset_that_takes_the_link() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 1_000, link);
    let out = h.at(2_000, Input::Radio(RadioEvent::Ready(INFO)));
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
    assert_eq!(h.core.state.phones.first().map(|l| l.link), None);
    assert_eq!(h.core.counters.resets, 1);
    h.ops.clear();
    h.at(2_500, started(&h.core));
    h.at(3_000, Input::Tick);
    assert!(matches!(h.ops.first(), Some(Op::Advertise(Some(_)))), "{:?}", h.ops);
}

/// Each start's answer names it, so an answer to a start the deadline replaced is not taken for
/// the new one's, and the new one's answer then is no restart.
#[test]
fn a_late_answer_for_an_earlier_start_is_not_this_ones() {
    use wrist_ble::policy::chip::{Action, Chip};
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let Some(Action::Start(first)) = core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF })).chip else { panic!() };
    let late = Instant(0) + CAPABILITIES.start_within;
    let Some(Action::Start(second)) = core.step(late, Input::Tick).chip else { panic!() };
    assert_ne!(first, second);
    core.step(late, Input::Started(first, Ok(INFO)));
    assert!(matches!(core.state.chip.state, Chip::Starting { .. }), "{:?}", core.state.chip.state);
    let out = core.step(late + Millis(300), Input::Started(second, Ok(INFO)));
    assert_eq!((core.state.chip.state, out.chip), (Chip::Ready(INFO), None));
    assert_eq!(core.counters.resets, 1, "the missed deadline alone");
}

/// The chip's own ready event is a boot nobody asked for: during a start it answers nothing, so a
/// driver that passed its boot's event before the answer does not loop resets.
#[test]
fn the_chips_ready_during_a_start_answers_nothing() {
    use wrist_ble::policy::chip::Chip;
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    for i in 0..10 {
        let t = Instant(i * 600_000);
        assert_eq!(core.step(t, Input::Radio(RadioEvent::Ready(INFO))).chip, None);
        assert!(matches!(core.state.chip.state, Chip::Starting { .. }));
        assert_eq!(core.step(t, started(&core)).chip, None);
        assert_eq!(core.state.chip.state, Chip::Ready(INFO));
        core.step(t + Millis(1), Input::Goals(Goals::OFF));
        core.step(t + Millis(2), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    }
    assert_eq!(core.counters.resets, 0);
}

/// A start that missed its deadline restarts the chip as surely as a reset does.
#[test]
fn a_start_past_its_deadline_counts_as_a_reset() {
    let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
    let out = core.step(Instant(0), Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    let out = core.step(out.next.unwrap(), Input::Tick);
    assert!(matches!(out.chip, Some(wrist_ble::policy::chip::Action::Start(_))), "{out:?}");
    assert_eq!(core.counters.resets, 1);
}

/// `BlueZ` accepts a request that changes nothing and sends no update (`fixtures/traces/bluez-*.log`).
#[test]
fn a_centrals_acceptance_ends_the_request_though_nothing_changes() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let link = ConnHandle::new(0x801);
    phone_up(&mut h, 0, link);
    h.at(1_500, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
    assert!(matches!(h.ops.last(), Some(Op::UpdateParams(..))), "{:?}", h.ops);
    let asked = h.next_id - 1;
    h.at(1_800, done(asked));
    // Nothing is left pending: the console's own ask goes out at once.
    assert!(h.core.pending().is_none());
    let now = wrist_bluenrg2::shadow::menu::interval_now_ask(6, 6).unwrap();
    h.at(2_000, Input::IntervalNow(now));
    let asks = h.ops.iter().filter(|op| matches!(op, Op::UpdateParams(l, _) if *l == link)).count();
    assert_eq!(asks, 2, "{:?}", h.ops);
}

/// Events taken in the order they came, then a snapshot holding those after its reading: the two agree.
#[test]
fn a_snapshot_taken_after_the_events_it_holds_agrees_with_them() {
    let link = ConnHandle::new(0x801);
    let none = wrist_ble::Snapshot { at: Instant(0), links: [None; wrist_ble::MAX_LINKS], advertising: false, scanning: false, initiating: false, anchor: None };

    // The phone's link ends after the reading: no phantom link, and advertising comes back.
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    phone_up(&mut h, 1_000, link);
    assert!(h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    h.at(10_001, Input::Radio(RadioEvent::LinkDown { link, reason: Reason(0x13) }));
    let before = h.ops.len();
    h.at(10_002, Input::Snapshot(Ok(none)));
    assert_eq!(h.core.state.phones.first().map(|l| l.link), None);
    run_to(&mut h, 12_000);
    assert!(h.ops[before..].iter().any(|op| matches!(op, Op::Advertise(Some(_)))), "{:?}", h.ops);
    assert!(h.core.state.radio.advertising.is_some());

    // The phone connects after the reading: its link kept, and no advertising over it.
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    assert!(h.core.state.radio.advertising.is_some());
    h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    phone_up(&mut h, 10_001, link);
    let before = h.ops.len();
    h.at(10_002, Input::Snapshot(Ok(snapshot_with(link, Some(false)))));
    run_to(&mut h, 12_000);
    assert_eq!(h.core.state.phones.first().map(|l| l.link), Some(link));
    assert!(!h.ops[before..].iter().any(|op| matches!(op, Op::Advertise(_))), "{:?}", h.ops);
    assert_eq!(h.core.counters.audit_mismatches, 0);
}

/// A snapshot that failed is asked for again after a while, longer each time it fails, and the
/// wait starts again after one that worked or with the radio.
#[test]
fn a_failed_snapshot_is_asked_for_again() {
    use wrist_ble::policy::engine::SNAPSHOT_RETRY;
    let retry = u64::from(SNAPSHOT_RETRY.0);
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    assert!(h.at(10_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip))).snapshot);
    let mut at = 10_000;
    for wait in [retry, 2 * retry, 4 * retry, 8 * retry, 16 * retry, 32 * retry, 32 * retry] {
        assert!(!h.at(at, Input::Snapshot(Err(wrist_ble::Fault::Silent))).snapshot);
        assert_eq!(h.next(), Some(Instant(at + wait)));
        assert!(!h.at(at + wait - 1, Input::Tick).snapshot);
        at += wait;
        assert!(h.at(at, Input::Tick).snapshot);
    }
    let none = wrist_ble::Snapshot { at: Instant(0), links: [None; wrist_ble::MAX_LINKS], advertising: true, scanning: false, initiating: false, anchor: None };
    // One that worked between a failure and its retry: no retry, and the next failure waits the least.
    h.at(at, Input::Snapshot(Err(wrist_ble::Fault::Silent)));
    h.at(at + 1, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(at + 2, Input::Snapshot(Ok(none)));
    assert!(h.next().is_none_or(|t| t.0 > at + 32 * retry), "{:?}", h.next());
    h.at(at + 3, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(at + 4, Input::Snapshot(Err(wrist_ble::Fault::Silent)));
    assert_eq!(h.next(), Some(Instant(at + 4 + retry)));
    // The radio off lets the retry go.
    for _ in 0..3 {
        let t = h.next().unwrap().0;
        h.at(t, Input::Tick);
        h.at(t + 1, Input::Snapshot(Err(wrist_ble::Fault::Silent)));
    }
    h.at(at + 60_000, Input::Goals(Goals::OFF));
    assert!(h.next().is_none(), "{:?}", h.next());
    // Back on, a first failure waits the least again.
    h.at(at + 61_000, Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    let up = started(&h.core);
    h.step(up);
    h.at(at + 62_000, Input::Radio(RadioEvent::EventsLost(Lost::Chip)));
    h.at(at + 62_000, Input::Snapshot(Err(wrist_ble::Fault::Silent)));
    assert_eq!(h.next(), Some(Instant(at + 62_000 + retry)));
}

fn wanting(peer: PeerAddr, profile: &'static Profile) -> Goals {
    Goals { radio_on: true, peripherals: [Some(Want { profile, peer, priority: 0 }), None, None], ..Goals::OFF }
}

fn strap_linked(h: &mut Harness, ms: u64) -> ConnHandle {
    let link = ConnHandle::new(0x802);
    h.at(ms, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Central, peer: strap(), params: Some(PHONE) }));
    assert!(matches!(h.core.state.peers[0].unwrap().machine.stage, Stage::Linked { .. }));
    link
}

static CSC: Profile = Profile { kind: Kind::Csc, service: BluetoothUuid::from_u16(0x1816), subscribe: &[BluetoothUuid::from_u16(0x2A5B)], cadence: Cadence::Events, silence: Silence::Idle, ..HR };

/// The same goals again leave each peripheral where it is.
#[test]
fn goals_set_again_keep_each_peripheral_as_it_is() {
    let mut h = Harness::new(wanting(strap(), &HR));
    strap_linked(&mut h, 1_000);
    let before = h.core.state.peers[0].unwrap().machine;
    let ops = h.ops.len();
    h.at(2_000, Input::Goals(wanting(strap(), &HR)));
    assert_eq!(h.core.state.peers[0].unwrap().machine, before);
    assert_eq!(h.ops.len(), ops, "{:?}", &h.ops[ops..]);
}

/// A peripheral wanted with another profile is let go and set up afresh, its link first.
#[test]
fn a_peripheral_wanted_with_another_profile_starts_afresh() {
    let mut h = Harness::new(wanting(strap(), &HR));
    let link = strap_linked(&mut h, 1_000);
    h.at(2_000, Input::Goals(wanting(strap(), &CSC)));
    assert_eq!(h.ops.last(), Some(&Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    h.at(2_100, Input::Radio(RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }));
    let p = h.core.state.peers[0].unwrap();
    assert_eq!(p.want.profile.kind, Kind::Csc);
    assert_eq!((p.machine.stage, p.machine.chosen_at), (Stage::Seeking { since: Instant(2_100), quick: 0 }, Instant(2_100)));
}

/// Another peripheral in a slot is looked for at once, or once the link to the one it replaces
/// is down.
#[test]
fn a_peripheral_replaced_by_another_is_looked_for() {
    let other = PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([6, 5, 4, 3, 2, 1]) };
    let mut h = Harness::new(wanting(strap(), &HR));
    h.at(2_000, Input::Goals(wanting(other, &HR)));
    let p = h.core.state.peers[0].unwrap();
    assert_eq!((p.want.peer, p.machine.stage), (other, Stage::Seeking { since: Instant(2_000), quick: 0 }));

    let mut h = Harness::new(wanting(strap(), &HR));
    let link = strap_linked(&mut h, 1_000);
    h.at(2_000, Input::Goals(wanting(other, &HR)));
    assert_eq!(h.ops.last(), Some(&Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    h.at(2_100, Input::Radio(RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }));
    let p = h.core.state.peers[0].unwrap();
    assert_eq!((p.want.peer, p.machine.stage), (other, Stage::Seeking { since: Instant(2_100), quick: 0 }));
    assert!(matches!(status(&h.core.state, h.now).peers[0].unwrap().state, PeerState::Finding { .. }));
}

/// A peripheral no longer wanted keeps its slot until its link is down.
#[test]
fn a_peripheral_let_go_is_disconnected_before_it_goes() {
    let mut h = Harness::new(wanting(strap(), &HR));
    let link = strap_linked(&mut h, 1_000);
    h.at(2_000, Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    assert_eq!(h.ops.last(), Some(&Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    assert!(matches!(h.core.state.peers[0].unwrap().machine.stage, Stage::Dropping { .. }));
    h.at(2_100, Input::Radio(RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }));
    assert!(h.core.state.peers[0].is_none());
}

/// Goals set again unchanged leave the settle clock; a change to what the radio plans for
/// restarts it.
#[test]
fn the_settle_clock_restarts_with_each_change_to_the_radios_goals() {
    let mut h = Harness::new(Goals { radio_on: true, ..Goals::OFF });
    let g = *h.core.goals();
    h.at(1_000, Input::Goals(g));
    assert_eq!(h.core.settled_since, Instant(0));
    let changes = [
        Goals { power: Power::Cable, ..g },
        Goals { phone: PhoneGoal { link: Power::Cable, ..g.phone }, ..g },
        Goals { phone: PhoneGoal { discoverable: false, ..g.phone }, ..g },
        Goals { radio_on: false, ..g },
    ];
    for (i, changed) in changes.into_iter().enumerate() {
        let ms = 2_000 * (i as u64 + 1);
        h.at(ms, Input::Goals(changed));
        assert_eq!(h.core.settled_since, Instant(ms), "{changed:?}");
        h.at(ms + 1_000, Input::Goals(g));
        if g.radio_on && !changed.radio_on {
            let up = started(&h.core);
            h.step(up);
        }
    }
}

/// A security request goes out beside an operation on another link.
#[test]
fn a_security_request_goes_beside_another_links_operation() {
    let mut h = Harness::new(wanting(strap(), &HR));
    let strap_link = strap_linked(&mut h, 1_000);
    phone_up(&mut h, 1_100, ConnHandle::new(0x801));
    h.at(2_000, Input::Goals(Goals { radio_on: true, ..Goals::OFF }));
    assert_eq!(h.core.pending().map(|p| p.op), Some(Op::Disconnect(strap_link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)));
    h.at(6_100, Input::Tick);
    assert_eq!(h.ops.last(), Some(&Op::RequestSecurity(ConnHandle::new(0x801))));
}

/// A peripheral stopped for a busy radio looks again once the planner fits it.
#[test]
fn a_peripheral_stopped_for_a_busy_radio_resumes_when_it_fits() {
    use wrist_ble::policy::plan::Conflict;
    let mut h = Harness::new(wanting(strap(), &HR));
    h.core.state.peers[0].as_mut().unwrap().machine.stage = Stage::Busy(Conflict::Transfer);
    h.at(5_000, Input::Tick);
    let m = h.core.state.peers[0].unwrap().machine;
    assert_eq!((m.stage, m.heard_at), (Stage::Seeking { since: Instant(5_000), quick: 0 }, Instant(5_000)));
}

/// No initiation beside advertising, nor advertising beside an initiation.
struct OneAtATime;

impl wrist_ble::Schedule for OneAtATime {
    fn admit(&self, a: &wrist_ble::Activities, c: &wrist_ble::Change) -> Result<wrist_ble::Admitted, wrist_ble::SchedKind> {
        use wrist_ble::Change;
        match c {
            Change::Initiate(Some(_)) if a.advertising.is_some() => Err(wrist_ble::SchedKind::NoSlot),
            Change::Advertise(Some(_)) if a.initiating.is_some() => Err(wrist_ble::SchedKind::NoSlot),
            _ => Scheduler.admit(a, c),
        }
    }
}

/// Nor is one offered: the rower shows as connecting, not failed.
#[test]
fn a_retry_leaves_a_peripheral_the_busy_radio_stopped_to_the_planner() {
    use wrist_ble::policy::plan::Conflict;
    use wrist_logic::workout::RowerState;
    let wanted = wanting(strap(), &HR);
    let mut h = Harness { core: Core::new(&CAPABILITIES, &OneAtATime, &MENU), now: Instant(0), ops: Vec::new(), next_id: 1 };
    h.step(Input::Goals(wanted));
    let up = started(&h.core);
    h.step(up);
    let machine = |h: &Harness| h.core.state.peers[0].unwrap().machine;
    let busy = machine(&h);
    assert_eq!(busy.stage, Stage::Busy(Conflict::Phone));
    h.ops.clear();
    h.at(5_000, Input::Retry(0));
    assert_eq!((machine(&h), h.ops.as_slice()), (busy, [].as_slice()));
    assert_eq!(busy.stage.stopped(), None);
    let shown = status(&h.core.state, h.now).peers[0].unwrap().state;
    assert_eq!(shown, PeerState::Busy(Conflict::Phone));
    assert_eq!(RowerState::of(true, true, shown.stopped()), RowerState::Connecting);
    h.at(6_000, Input::Goals(Goals { phone: PhoneGoal { discoverable: false, ..wanted.phone }, ..wanted }));
    assert_eq!(machine(&h).stage, Stage::Seeking { since: Instant(6_000), quick: 0 });
    assert!(matches!(h.ops.last(), Some(Op::Connect(..))), "{:?}", h.ops);
}

/// A strap chosen before a night with the radio off is looked for when the radio comes back,
/// with the whole give-up ahead of it, and still given up on that long after.
#[test]
fn the_give_up_waits_for_the_radio() {
    let wanted = wanting(strap(), &HR);
    let mut h = Harness::new(wanted);
    h.at(1_000, Input::Goals(Goals { radio_on: false, ..wanted }));
    run_to(&mut h, 1_000 + 3 * u64::from(GIVE_UP.0));
    let on = h.now.0 + 1_000;
    h.at(on, Input::Goals(wanted));
    let up = started(&h.core);
    h.step(up);
    looked_for_then_given_up(&mut h, on);
}

/// So too after the chip was held for a fault and started again.
#[test]
fn the_give_up_waits_for_a_chip_held_after_a_fault() {
    use wrist_ble::policy::chip::{Chip, RESETS_PER_HOUR};
    let mut h = Harness::new(wanting(strap(), &HR));
    for i in 0..=RESETS_PER_HOUR as u64 {
        h.at(1_000 + i, Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::PowerOn)));
        if matches!(h.core.state.chip.state, Chip::Starting { .. }) {
            let up = started(&h.core);
            h.step(up);
        }
    }
    assert!(matches!(h.core.state.chip.state, Chip::Fault { .. }), "{:?}", h.core.state.chip.state);
    run_to(&mut h, 2_000 + 3 * u64::from(GIVE_UP.0));
    let on = h.now.0;
    h.at(on, Input::RetryRadio);
    let up = started(&h.core);
    h.step(up);
    looked_for_then_given_up(&mut h, on);
}

fn looked_for_then_given_up(h: &mut Harness, on: u64) {
    let stage = |h: &Harness| h.core.state.peers[0].unwrap().machine.stage;
    assert_eq!(stage(h), Stage::Seeking { since: Instant(on), quick: 0 });
    run_to(h, on + u64::from(GIVE_UP.0) - 1);
    assert!(!matches!(stage(h), Stage::Stopped(_)), "{:?}", stage(h));
    run_to(h, on + u64::from(GIVE_UP.0) + 1_000);
    assert_eq!(stage(h), Stage::Stopped(StopReason::NotFound));
}

/// A chip restart in a workout's slow search leaves its end where it was.
#[test]
fn a_chip_restart_keeps_a_workouts_slow_search_to_its_end() {
    use wrist_ble::policy::peripheral::SLOW_FOR;
    let mut h = Harness::new(Goals { workout: true, ..wanting(strap(), &HR) });
    let end = u64::from(GIVE_UP.0 + SLOW_FOR.0);
    run_to(&mut h, end - 120_000);
    h.at(h.now.0, Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::PowerOn)));
    let up = started(&h.core);
    h.step(up);
    run_to(&mut h, end - 1_000);
    assert!(!matches!(h.core.state.peers[0].unwrap().machine.stage, Stage::Stopped(_)));
    run_to(&mut h, end + 1_000);
    assert_eq!(h.core.state.peers[0].unwrap().machine.stage, Stage::Stopped(StopReason::NotFound));
}

/// The radio turned on in a workout's slow search starts with no workout among its goals until the
/// chip is up; one whose workout ended while it was off never has it again.
#[test]
fn a_slow_search_the_radio_was_turned_off_in_starts_again_in_full() {
    for ended in [false, true] {
        let wanted = wanting(strap(), &HR);
        let recording = Goals { workout: true, ..wanted };
        let mut h = Harness::new(recording);
        run_to(&mut h, u64::from(GIVE_UP.0) + 60_000);
        assert!(h.core.state.peers[0].unwrap().machine.slow_until.is_some());
        h.at(h.now.0, Input::Goals(Goals { radio_on: false, ..recording }));
        let on = h.now.0 + 5_000;
        h.at(on, Input::Goals(wanted));
        let up = started(&h.core);
        h.step(up);
        h.at(on, Input::Tick);
        if !ended {
            h.at(on, Input::Goals(recording));
        }
        run_to(&mut h, on + u64::from(GIVE_UP.0) - 1);
        let stage = h.core.state.peers[0].unwrap().machine.stage;
        assert!(!matches!(stage, Stage::Stopped(_)), "ended {ended}: {stage:?}");
        run_to(&mut h, on + u64::from(GIVE_UP.0) + 1_000);
        assert_eq!(h.core.state.peers[0].unwrap().machine.stage.stopped().is_some(), ended);
    }
}

/// A slow search the radio outlasted is over: no deadline is left behind it.
#[test]
fn a_slow_search_the_radio_outlasted_leaves_no_deadline_behind() {
    use wrist_ble::policy::peripheral::SLOW_FOR;
    let wanted = Goals { workout: true, ..wanting(strap(), &HR) };
    let mut h = Harness::new(wanted);
    run_to(&mut h, u64::from(GIVE_UP.0) + 1_000);
    let off = h.now.0;
    h.at(off, Input::Goals(Goals { radio_on: false, ..wanted }));
    let on = off + 2 * u64::from(SLOW_FOR.0);
    h.at(on, Input::Goals(wanted));
    let up = started(&h.core);
    let next = h.step(up).next;
    assert!(next.is_some_and(|t| t.0 > on), "{next:?}");
    let m = h.core.state.peers[0].unwrap().machine;
    assert_eq!((m.stage, m.slow_until), (Stage::Seeking { since: Instant(on), quick: 0 }, None));
}

/// A chip reset under a linked strap counts the one search it starts, not two.
#[test]
fn a_chip_reset_counts_one_attempt() {
    let mut h = Harness::new(wanting(strap(), &HR));
    strap_linked(&mut h, 1_000);
    h.at(2_000, Input::Radio(RadioEvent::ChipReset(wrist_ble::ResetCause::PowerOn)));
    let attempts = h.core.state.peers[0].unwrap().machine.attempts;
    let up = started(&h.core);
    h.step(up);
    assert_eq!(h.core.state.peers[0].unwrap().machine.attempts, attempts);
}
