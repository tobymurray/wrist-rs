//! The shadow, fed packets and commands as a driver would.

use wrist_ble::{AddrKind, BdAddr, ConnHandle, Instant, LeConnRole, LinkStatus, Millis, Op, OpKind, PeerAddr, Snapshot, MAX_LINKS};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::phone::{PhoneLink, Security};
use wrist_ble::policy::status::Admission;
use wrist_ble::policy::State;
use wrist_bluenrg2::shadow::verdict::Disagreement;
use wrist_bluenrg2::shadow::{trace, DriverOp, Observer, Shadow};
use wrist_bluenrg2::shadow::menu::interval_now_ask;
use wrist_bluenrg2::INFO;

#[derive(Default)]
struct Log {
    drivers: Vec<(u64, DriverOp, &'static str)>,
    ops: Vec<(u64, Op)>,
    snapshots: Vec<Snapshot>,
    found: Vec<Disagreement>,
    steps: usize,
}

impl Observer for Log {
    const RECORD: bool = true;

    fn driver(&mut self, at: Instant, op: DriverOp, name: &'static str, _: &[u8]) {
        self.drivers.push((at.0, op, name));
    }

    fn op(&mut self, at: Instant, op: &Op, _: bool) {
        self.ops.push((at.0, *op));
    }

    fn snapshot(&mut self, s: &Snapshot) {
        self.snapshots.push(*s);
    }

    fn disagreed(&mut self, d: Disagreement) {
        self.found.push(d);
    }

    fn stepped(&mut self, _: Instant, _: &State) {
        self.steps += 1;
    }
}

/// Any chip: nothing here reads its identity.
const BOOTED: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x01];
const WATCHDOG: &[u8] = &[0x04, 0xFF, 0x03, 0x01, 0x00, 0x05];
const PHONE: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x01, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
/// A link the watch made as central.
const SENSOR: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x02, 0x08, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
const ENCRYPTED: &[u8] = &[0x04, 0x08, 0x04, 0x00, 0x01, 0x08, 0x01];
const ACCEPTED: &[u8] = &[0x04, 0xFF, 0x06, 0x00, 0x08, 0x01, 0x08, 0x00, 0x00];
/// A command's reply, which no operation ends with.
const REPLY: &[u8] = &[0x04, 0x0E, 0x04, 0x01, 0x83, 0xFC, 0x00];
/// A packet shorter than its own length, after which the core asks for a snapshot.
const CUT: &[u8] = &[0x04, 0x3E, 0x13, 0x01];

fn disconnected(handle: u16) -> Vec<u8> {
    let [lo, hi] = handle.to_le_bytes();
    vec![0x04, 0x05, 0x04, 0x00, lo, hi, 0x13]
}

fn goals() -> Goals {
    Goals { radio_on: true, phone: PhoneGoal { discoverable: true, beside: false, link: Power::Cable }, power: Power::Cable, ..Goals::OFF }
}

/// Up and advertising at 100 ms, the driver's advertising beside the core's.
fn up() -> Shadow<Log> {
    let mut s = Shadow::new(INFO, goals(), Log::default());
    s.set_goals(Instant(0), goals());
    s.boot(Instant(100), BOOTED);
    s.command(Instant(100), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s
}

fn asks(log: &Log) -> Vec<u64> {
    log.ops.iter().filter(|(_, op)| op.kind() == OpKind::UpdateParams).map(|(t, _)| *t).collect()
}

#[test]
fn each_command_that_is_an_operation_is_read_as_one() {
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    // 0xFC9D ends no procedure 0x01, so is no operation with these parameters.
    for code in [0xFC81, 0xFC83, 0xFC88, 0xFC8D, 0xFC93, 0xFC95, 0xFC97, 0xFC9D, 0xFCA5, 0xFD81, 0xFC9E, 0xFC17] {
        s.command(Instant(0), code, &[0x01, 0x08, 0x01, 0x00, 0x18, 0x00, 0x04, 0x00, 0x58, 0x02]);
    }
    s.command(Instant(0), 0xFC9D, &[0x02]);
    s.command(Instant(0), 0xFC9D, &[0x40]);
    s.command(Instant(0), 0xFC9C, &[0x50, 0x00, 0x28, 0x00, 0x00, 1, 2, 3, 4, 5, 6, 0x01, 40, 0, 40, 0, 0, 0, 0x90, 0x01, 4, 0, 4, 0]);
    let read: Vec<(DriverOp, &str)> = s.observer.drivers.iter().map(|&(_, d, n)| (d, n)).collect();
    assert_eq!(
        read,
        [
            (DriverOp::StopAdvertising, "stop advertising"),
            (DriverOp::Advertise(0x0108, 0x1800), "advertise"),
            (DriverOp::Other(OpKind::Passkey), "answer with a passkey"),
            (DriverOp::Other(OpKind::RequestSecurity), "ask the central to pair"),
            (DriverOp::Other(OpKind::Disconnect), "disconnect"),
            (DriverOp::Other(OpKind::AllowRebond), "allow a rebond"),
            (DriverOp::Other(OpKind::Scan), "scan"),
            (DriverOp::Confirm(true), "answer the comparison"),
            (DriverOp::AskParams(0x0001, 0x0018, 0x0004), "ask the central for parameters"),
            (DriverOp::AskParams(0x0001, 0x0018, 0x0004), "set a peripheral's parameters"),
            (DriverOp::Other(OpKind::Scan), "end the scan"),
            (DriverOp::Other(OpKind::CancelConnect), "cancel the connection"),
            (DriverOp::Other(OpKind::Connect), "connect"),
        ]
    );
}

#[test]
fn a_peripherals_parameters_set_are_not_the_consoles_ask() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    s.event(Instant(400), SENSOR);
    s.command(Instant(500), 0xFC9E, &[0x00, 0x08, 6, 0, 6, 0, 0, 0, 0xF4, 0x01, 0, 0, 0, 0]);
    assert_ne!(s.phone_want(), Some(interval_now_ask(6, 6).unwrap()));
}

#[test]
fn the_core_is_owed_a_tick_once_it_waits_for_one() {
    let mut s = Shadow::new(INFO, goals(), Log::default());
    assert_eq!(s.next(), None);
    s.set_goals(Instant(10), goals());
    assert!(s.next().is_some_and(|n| n.0 > 10), "{:?}", s.next());
}

#[test]
fn an_action_left_alone_is_due_to_be_judged_once_it_can_no_longer_agree() {
    let mut s = Shadow::new(INFO, Goals::OFF, Log::default());
    s.command(Instant(300), 0xFC95, &[0x01, 0x08]);
    assert_eq!(s.next(), Some(Instant(601)));
    s.advance(Instant(600));
    assert_eq!(s.observer.found, []);
    s.advance(Instant(601));
    assert_eq!(s.observer.found.len(), 1, "{:?}", s.observer.found);
}

#[test]
fn the_end_of_a_record_judges_what_still_waits() {
    let mut s = up();
    assert_eq!(s.observer.found, []);
    s.command(Instant(200), 0xFC95, &[0x01, 0x08]);
    assert_eq!(s.observer.found, []);
    s.finish();
    assert_eq!(s.observer.found.len(), 1, "{:?}", s.observer.found);
}

#[test]
fn the_consoles_ask_is_for_the_phones_link() {
    let mut s = up();
    let ask = Some(interval_now_ask(6, 6).unwrap());
    s.interval_now(Instant(150), 6, 6);
    assert_ne!(s.phone_want(), ask, "no link to ask");
    s.event(Instant(200), PHONE);
    assert_ne!(s.phone_want(), ask, "nor a link that came up after");
    s.interval_now(Instant(250), 6, 6);
    assert_eq!(s.phone_want(), ask);
    s.event(Instant(300), ENCRYPTED);
    s.event(Instant(400), &disconnected(0x0802));
    assert_eq!(s.phone_want(), ask, "another link's end");
    s.event(Instant(500), &disconnected(0x0801));
    assert_ne!(s.phone_want(), ask, "the phone's link ended");
}

#[test]
fn the_consoles_ask_ends_where_the_drivers_timing_changes_or_the_radio_goes_off() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    let ask = Some(interval_now_ask(6, 6).unwrap());
    s.interval_now(Instant(250), 6, 6);
    s.timing(Instant(300), Power::Cable, true);
    assert_eq!((s.phone_want(), s.goals().phone.link), (ask, Power::Cable), "a transfer on the cable");
    s.timing(Instant(350), Power::Battery, true);
    assert_eq!((s.phone_want(), s.goals().power), (ask, Power::Battery), "the battery during a transfer");
    s.timing(Instant(400), Power::Battery, false);
    assert_ne!(s.phone_want(), ask, "the battery's own");
    s.interval_now(Instant(420), 6, 6);
    s.timing(Instant(430), Power::Cable, false);
    assert_ne!(s.phone_want(), ask, "the cable's own");
    s.timing(Instant(440), Power::Battery, false);
    s.interval_now(Instant(450), 6, 6);
    s.timing(Instant(500), Power::Battery, true);
    assert_ne!(s.phone_want(), ask, "a transfer on the battery");
    s.interval_now(Instant(550), 6, 6);
    s.radio(Instant(600), true);
    assert_eq!(s.phone_want(), ask, "`ble on` while on");
    s.radio(Instant(650), false);
    assert_ne!(s.phone_want(), ask, "`ble off`");
}

#[test]
fn a_timing_that_changes_nothing_tells_the_core_nothing() {
    let mut s = up();
    let steps = s.observer.steps;
    s.timing(Instant(200), Power::Cable, false);
    s.timing(Instant(300), Power::Cable, true);
    assert_eq!(s.observer.steps, steps, "a transfer on the cable");
    s.timing(Instant(400), Power::Battery, true);
    assert!(s.observer.steps > steps);
}

#[test]
fn a_chip_that_restarts_ends_the_consoles_ask() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.interval_now(Instant(220), 6, 6);
    s.event(Instant(400), WATCHDOG);
    s.boot(Instant(2_500), BOOTED);
    assert_ne!(s.phone_want(), Some(interval_now_ask(6, 6).unwrap()));
}

#[test]
fn a_transfer_on_battery_asks_the_cables_timing() {
    let mut s = up();
    s.timing(Instant(150), Power::Battery, false);
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    s.event(Instant(400), ACCEPTED);
    s.timing(Instant(500), Power::Battery, true);
    let asked: Vec<(u16, u16, u16)> = s.observer.ops.iter().filter_map(|(_, op)| match op {
        Op::UpdateParams(_, p) => Some((p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency())),
        _ => None,
    }).collect();
    assert_eq!(asked.last(), Some(&(12, 24, 0)), "{asked:?}");
}

#[test]
fn a_snapshot_is_the_chip_as_the_driver_and_the_chip_left_it() {
    let mut s = up();
    s.event(Instant(200), CUT);
    s.event(Instant(300), PHONE);
    s.event(Instant(400), CUT);
    s.event(Instant(500), &disconnected(0x0801));
    s.command(Instant(550), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s.command(Instant(650), 0xFC81, &[]);
    s.event(Instant(700), CUT);
    let seen: Vec<_> = s.observer.snapshots.iter().map(|n| (n.at.0, n.advertising, n.links[0].map(|l| (l.link.raw(), l.role, l.encrypted)))).collect();
    assert_eq!(seen, [(200, true, None), (400, false, Some((0x0801, LeConnRole::Peripheral, None))), (700, false, None)]);
}

/// A link seen encrypted stays so until it ends, so the snapshot says so and the core keeps it
/// secure; one not seen encrypted may have been behind the lost events, so it can't say.
#[test]
fn a_snapshot_says_the_phones_link_is_encrypted_once_seen_so() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), CUT);
    s.event(Instant(400), ENCRYPTED);
    s.event(Instant(500), CUT);
    s.event(Instant(600), &disconnected(0x0801));
    s.event(Instant(700), PHONE);
    s.event(Instant(800), CUT);
    let seen: Vec<_> = s.observer.snapshots.iter().map(|n| (n.at.0, n.links[0].and_then(|l| l.encrypted))).collect();
    assert_eq!(seen, [(300, None), (500, Some(true)), (800, None)]);
    s.event(Instant(900), ENCRYPTED);
    s.event(Instant(1_000), CUT);
    assert!(matches!(s.state().phones.first(), Some(l) if l.security == Security::Secure), "{:?}", s.state().phones);
}

/// A second central's link coming up leaves the first's in the snapshot, each encrypted as seen.
#[test]
fn a_snapshot_holds_each_centrals_link() {
    const SECOND: &[u8] = &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x03, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00];
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    s.event(Instant(400), SECOND);
    s.event(Instant(500), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    let links: Vec<_> = n.links.iter().flatten().map(|l| (l.link.raw(), l.encrypted)).collect();
    assert_eq!(links, [(0x0801, Some(true)), (0x0803, None)]);
}

/// Encryption Change names the link it is for (Core 6.0 Vol 4 Part E §7.7.8), so a sensor's says
/// nothing of the phone's.
#[test]
fn another_links_encryption_is_not_the_phones() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(250), SENSOR);
    s.event(Instant(300), &[0x04, 0x08, 0x04, 0x00, 0x02, 0x08, 0x01]);
    s.event(Instant(400), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    assert_eq!(n.links[0].map(|l| (l.link.raw(), l.encrypted)), Some((0x0801, None)));
}

#[test]
fn a_link_the_watch_made_as_central_is_not_the_phone() {
    let mut s = up();
    s.event(Instant(200), SENSOR);
    s.event(Instant(300), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    assert_eq!((n.advertising, n.links[0].map(|l| l.link.raw())), (true, None));
}

#[test]
fn a_chip_that_comes_up_again_holds_no_link() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.command(Instant(250), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s.radio(Instant(300), false);
    s.radio(Instant(400), true);
    s.boot(Instant(500), BOOTED);
    s.event(Instant(600), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    assert_eq!((n.advertising, n.links[0].map(|l| l.link.raw())), (false, None));
}

#[test]
fn a_watch_reset_forgets_the_link_and_the_advertising() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.command(Instant(250), 0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00]);
    s.restart(Instant(1_000));
    s.set_goals(Instant(1_000), goals());
    s.boot(Instant(1_100), BOOTED);
    s.event(Instant(1_200), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    assert_eq!((n.advertising, n.links[0].map(|l| l.link.raw())), (false, None));
}

#[test]
fn the_centrals_acceptance_ends_the_ask_and_nothing_else_does() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    let first = asks(&s.observer);
    assert_eq!(first.len(), 1, "{:?}", s.observer.ops);
    s.event(Instant(400), REPLY);
    s.timing(Instant(500), Power::Battery, false);
    assert_eq!(asks(&s.observer), first, "a second ask while the first is on air");
    s.event(Instant(600), ACCEPTED);
    assert_eq!(asks(&s.observer).last(), Some(&600));
}

/// The chip's Command Status for `opcode`.
fn command_status(status: u8, opcode: u16) -> Vec<u8> {
    bluenrg2::command_status(opcode, bluenrg2::BleStatus::new(status)).to_vec()
}

/// The phone up unencrypted and the core's security request asked beside the driver's.
fn asked_to_pair() -> Shadow<Log> {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.advance(Instant(5_200));
    assert_eq!(s.observer.ops.last(), Some(&(5_200, Op::RequestSecurity(wrist_ble::ConnHandle::new(0x0801)))));
    s.command(Instant(5_200), 0xFC8D, &[0x01, 0x08]);
    s
}

/// The driver's security request refused for good fails the core's pairing at once, where any
/// other refusal leaves it waiting for the outcome.
#[test]
fn the_drivers_refusal_is_the_cores_own_answer() {
    for (status, fails) in [(0x40, true), (0x0C, false), (0x00, false)] {
        let mut s = asked_to_pair();
        s.event(Instant(5_201), &command_status(status, 0xFC8D));
        assert_eq!(s.state().phones.first().is_some_and(PhoneLink::may_ask_params), fails, "status {status:02x}");
    }
    let mut s = asked_to_pair();
    s.command(Instant(5_201), 0xFC8D, &[0x02, 0x08]);
    s.event(Instant(5_202), &command_status(0x40, 0xFC8D));
    assert!(!s.state().phones.first().is_some_and(PhoneLink::may_ask_params), "another link's request");
    let mut s = asked_to_pair();
    s.event(Instant(5_201), &command_status(0x40, 0xFC81));
    assert!(!s.state().phones.first().is_some_and(PhoneLink::may_ask_params), "another command's reply");
    let mut s = asked_to_pair();
    s.command(Instant(5_201), 0xFD81, &[0x01, 0x08, 80, 0, 160, 0, 4, 0, 0x58, 0x02]);
    s.event(Instant(5_202), &command_status(0x40, 0xFD81));
    assert!(!s.state().phones.first().is_some_and(PhoneLink::may_ask_params), "another kind of command on the link");
    assert!(s.observer.found.is_empty(), "{:?}", s.observer.found);
}

/// A refusal that comes after the link's end is not connected, as the driver reads it: the core
/// ended its request with the link and is told nothing more.
#[test]
fn a_refusal_after_the_links_end_tells_the_core_nothing() {
    let mut s = asked_to_pair();
    s.event(Instant(5_201), &disconnected(0x0801));
    let steps = s.observer.steps;
    s.event(Instant(5_202), &command_status(0x40, 0xFC8D));
    assert_eq!(s.observer.steps, steps);
    let mut s = asked_to_pair();
    let steps = s.observer.steps;
    s.event(Instant(5_202), &command_status(0x40, 0xFC8D));
    assert!(s.observer.steps > steps, "on a link still up");
}

/// A link back up on its old handle inside the driver's lost read, which the snapshot then holds,
/// is no longer down: its refusal reaches the core.
#[test]
fn a_link_back_up_inside_a_lost_read_is_not_down() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), &disconnected(0x0801));
    s.lost_read(Instant(400));
    s.snapshotted(Instant(410), Ok(drivers_snapshot(410)));
    s.advance(Instant(5_410));
    assert_eq!(s.observer.ops.last(), Some(&(5_410, Op::RequestSecurity(ConnHandle::new(0x0801)))));
    s.command(Instant(5_410), 0xFC8D, &[0x01, 0x08]);
    s.event(Instant(5_411), &command_status(0x40, 0xFC8D));
    assert!(s.state().phones.first().is_some_and(PhoneLink::may_ask_params));
}

/// `ACI_L2CAP_CONNECTION_PARAMETER_UPDATE_REQ`'s parameters for the phone's link.
fn ask_params(min: u16, max: u16, latency: u16, timeout: u16) -> Vec<u8> {
    [0x0801u16, min, max, latency, timeout].iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// The phone's link encrypted and the core's ask on air beside the driver's, then the console's
/// ask while the central has yet to answer, which the chip answers `status`.
fn console_ask_answered(status: u8) -> Shadow<Log> {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    let Some(&(_, Op::UpdateParams(_, p))) = s.observer.ops.last() else { panic!("{:?}", s.observer.ops) };
    s.command(Instant(300), 0xFD81, &ask_params(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    s.event(Instant(301), &command_status(0x00, 0xFD81));
    s.command(Instant(400), 0xFD81, &ask_params(6, 6, 0, 500));
    s.event(Instant(401), &command_status(status, 0xFD81));
    s.advance(Instant(2_000));
    s.finish();
    s
}

/// An ask the chip refused busy never reached the air, so the core's not making it is no
/// disagreement; one refused otherwise is owed as any ask is.
#[test]
fn a_drivers_ask_the_chip_refused_busy_is_owed_nothing() {
    assert_eq!(console_ask_answered(0x46).observer.found, []);
    let found = console_ask_answered(0x12).observer.found;
    let lines: Vec<String> = found.iter().map(ToString::to_string).collect();
    assert_eq!(lines.first().map(String::as_str), Some("400: the driver asked for 6-6 units, latency 0 and the core did not"), "{lines:?}");
}

/// `LE Connection Update Complete` on the phone's link.
fn updated(interval: u16, latency: u16, timeout: u16) -> Vec<u8> {
    let mut packet = vec![0x04, 0x3E, 0x0A, 0x03, 0x00, 0x01, 0x08];
    for v in [interval, latency, timeout] {
        packet.extend(v.to_le_bytes());
    }
    packet
}

/// `ble interval now 6 6` as the watch runs it: the console's request, then the driver's ask.
fn interval_now_6(s: &mut Shadow<Log>, at: u64) {
    s.interval_now(Instant(at), 6, 6);
    s.command(Instant(at), 0xFD81, &ask_params(6, 6, 0, 500));
    s.event(Instant(at + 1), &command_status(0x00, 0xFD81));
}

/// The operator's repeat of an ask the central refused, or granted outside its range, is one the
/// core has already made: the driver's is owed nothing.
#[test]
fn a_console_ask_repeated_after_the_centrals_answer_is_no_disagreement() {
    let refused: &[u8] = &[0x04, 0xFF, 0x06, 0x00, 0x08, 0x01, 0x08, 0x01, 0x00];
    for answer in [vec![refused.to_vec()], vec![ACCEPTED.to_vec(), updated(12, 0, 500)]] {
        let mut s = up();
        s.event(Instant(200), PHONE);
        s.event(Instant(300), ENCRYPTED);
        let Some(&(_, Op::UpdateParams(_, p))) = s.observer.ops.last() else { panic!("{:?}", s.observer.ops) };
        s.command(Instant(300), 0xFD81, &ask_params(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
        s.event(Instant(301), &command_status(0x00, 0xFD81));
        s.event(Instant(400), ACCEPTED);
        s.event(Instant(500), &updated(p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
        interval_now_6(&mut s, 5_000);
        for (i, packet) in answer.iter().enumerate() {
            s.event(Instant(5_100 + 100 * i as u64), packet);
        }
        interval_now_6(&mut s, 10_000);
        s.advance(Instant(12_000));
        s.finish();
        assert_eq!(asks(&s.observer), [300, 5_000], "{answer:02x?}");
        assert_eq!(s.observer.found, [], "{answer:02x?}");
    }
}

/// The operator's repeat while the core still holds its own ask open, for a central that never
/// answered it, is that ask again; the chip's timeout then closes the link to asks.
#[test]
fn a_console_ask_repeated_over_the_cores_unanswered_one_is_no_disagreement() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    let Some(&(_, Op::UpdateParams(_, p))) = s.observer.ops.last() else { panic!("{:?}", s.observer.ops) };
    s.command(Instant(300), 0xFD81, &ask_params(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    s.event(Instant(301), &command_status(0x00, 0xFD81));
    s.event(Instant(400), ACCEPTED);
    s.event(Instant(500), &updated(p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    interval_now_6(&mut s, 5_000);
    interval_now_6(&mut s, 34_000);
    s.event(Instant(35_000), &[0x04, 0xFF, 0x05, 0x01, 0x08, 0x01, 0x08, 0x00]);
    s.advance(Instant(60_000));
    s.finish();
    assert_eq!(s.observer.found, []);
}

/// The same after lost events, which the core recovers from with its ask still open: the driver's
/// repeat is owed nothing.
#[test]
fn a_console_ask_repeated_after_lost_events_is_owed_nothing() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    let Some(&(_, Op::UpdateParams(_, p))) = s.observer.ops.last() else { panic!("{:?}", s.observer.ops) };
    s.command(Instant(300), 0xFD81, &ask_params(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    s.event(Instant(301), &command_status(0x00, 0xFD81));
    s.event(Instant(400), ACCEPTED);
    s.event(Instant(500), &updated(p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    interval_now_6(&mut s, 5_000);
    s.event(Instant(5_100), CUT);
    interval_now_6(&mut s, 10_000);
    s.event(Instant(10_500), &[0x04, 0xFF, 0x06, 0x00, 0x08, 0x01, 0x08, 0x01, 0x00]);
    s.advance(Instant(60_000));
    s.finish();
    assert!(s.observer.found.iter().all(|d| d.core), "{:?}", s.observer.found);
}

/// A console ask the core holds back for the link to settle is not one it has made: the driver's
/// repeat in the meantime is owed.
#[test]
fn a_console_ask_the_core_has_yet_to_make_is_owed() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    let Some(&(_, Op::UpdateParams(_, p))) = s.observer.ops.last() else { panic!("{:?}", s.observer.ops) };
    s.command(Instant(300), 0xFD81, &ask_params(p.interval_min().as_u16(), p.interval_max().as_u16(), p.latency(), p.timeout().as_u16()));
    s.event(Instant(301), &command_status(0x00, 0xFD81));
    s.event(Instant(400), ACCEPTED);
    s.event(Instant(1_000), &updated(6, 0, 500));
    interval_now_6(&mut s, 2_000);
    s.event(Instant(3_000), &updated(12, 0, 500));
    interval_now_6(&mut s, 3_500);
    s.advance(Instant(4_500));
    s.finish();
    assert!(s.observer.found.iter().any(|d| d.at == 3_500 && !d.core), "{:?}", s.observer.found);
}

/// The phone's link 0x0801 as the driver's snapshot holds it, not advertising.
fn drivers_snapshot(at: u64) -> Snapshot {
    let mut links = [None; MAX_LINKS];
    links[0] = Some(LinkStatus { link: ConnHandle::new(0x0801), role: LeConnRole::Peripheral, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) }, encrypted: Some(false) });
    Snapshot { at: Instant(at), links, advertising: false, scanning: false, initiating: false, anchor: None }
}

/// A record's lost read of the driver's: the core resyncs from the driver's snapshot, not the
/// shadow's, and so does every one after it until the watch resets.
#[test]
fn after_a_drivers_lost_read_the_snapshots_are_the_drivers() {
    let mut s = up();
    s.lost_read(Instant(200));
    assert_eq!(s.observer.snapshots, []);
    assert!(s.take_snapshot());
    s.snapshotted(Instant(210), Ok(drivers_snapshot(210)));
    assert_eq!(s.state().phones.first().map(|l| l.link), Some(ConnHandle::new(0x0801)));
    assert_eq!(s.state().radio.advertising, None);
    s.event(Instant(300), CUT);
    assert_eq!(s.observer.snapshots.len(), 1);
    assert!(s.take_snapshot());
    s.restart(Instant(1_000));
    s.set_goals(Instant(1_000), goals());
    s.boot(Instant(1_100), BOOTED);
    s.event(Instant(1_200), CUT);
    assert_eq!(s.observer.snapshots.len(), 2);
    assert!(!s.snapshot_wanted());
}

/// A record's driver that drives the core answers its snapshot asks, a lost read or not; one
/// that does not leaves them to the shadow.
#[test]
fn a_driven_record_takes_the_drivers_snapshots() {
    let mut s = up();
    s.driven(true);
    s.event(Instant(200), CUT);
    assert_eq!(s.observer.snapshots, []);
    assert!(s.take_snapshot());
    s.snapshotted(Instant(210), Ok(drivers_snapshot(210)));
    assert_eq!(s.state().phones.first().map(|l| l.link), Some(ConnHandle::new(0x0801)));
    s.driven(false);
    s.event(Instant(300), CUT);
    assert_eq!(s.observer.snapshots.len(), 2);
    assert!(!s.snapshot_wanted());
}

#[test]
fn every_snapshot_the_driver_can_take_is_carried() {
    let mut s = drivers_snapshot(5);
    let link = s.links[0].unwrap();
    for (i, slot) in s.links.iter_mut().enumerate() {
        let encrypted = [None, Some(false), Some(true)][i % 3];
        let role = if i % 2 == 0 { LeConnRole::Central } else { LeConnRole::Peripheral };
        *slot = Some(LinkStatus { link: ConnHandle::new(0x0EFF - u16::try_from(i).unwrap()), role, encrypted, ..link });
    }
    for flags in 0..8u8 {
        (s.advertising, s.scanning, s.initiating) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
        let mut bytes = [0; trace::SNAPSHOT_MAX];
        let len = trace::encode(&s, &mut bytes);
        assert_eq!((len, bytes[0]), (trace::SNAPSHOT_MAX, flags));
        assert_eq!(trace::decode(Instant(5), &bytes[..len]), Some(s));
    }
    assert_eq!(trace::decode(Instant(5), &[0, 0x00, 0x0F, 1, 0]), None);
}

#[test]
fn a_snapshot_is_carried_in_the_trace_as_the_core_reads_it() {
    let mut s = drivers_snapshot(5);
    s.links[2] = Some(LinkStatus { link: ConnHandle::new(0x0802), role: LeConnRole::Central, encrypted: None, ..s.links[0].unwrap() });
    s.links[3] = Some(LinkStatus { link: ConnHandle::new(0x0803), role: LeConnRole::Central, encrypted: Some(true), ..s.links[0].unwrap() });
    s.scanning = true;
    let mut bytes = [0; trace::SNAPSHOT_MAX];
    let len = trace::encode(&s, &mut bytes);
    assert_eq!(&bytes[..len], [0x02, 0x01, 0x08, 1, 0, 0x02, 0x08, 0, 2, 0x03, 0x08, 0, 1]);
    let back = trace::decode(Instant(5), &bytes[..len]).unwrap();
    let packed: Vec<_> = s.links.iter().flatten().copied().collect();
    assert_eq!(back.links.iter().flatten().copied().collect::<Vec<_>>(), packed);
    assert_eq!(Snapshot { links: back.links, ..s }, back);
    for flags in [1, 4] {
        assert_eq!(trace::decode(Instant(5), &[flags]).map(|n| (n.advertising, n.initiating)), Some((flags == 1, flags == 4)));
    }
    for bad in [&[][..], &[8], &[0, 1, 8, 1], &[0, 1, 8, 2, 0], &[0, 1, 8, 1, 3]] {
        assert_eq!(trace::decode(Instant(5), bad), None, "{bad:?}");
    }
    let full = [0u8; 1 + 4 * (MAX_LINKS + 1)];
    assert_eq!(trace::decode(Instant(5), &full), None);
    assert!(trace::decode(Instant(5), &full[..trace::SNAPSHOT_MAX]).is_some());
}

#[test]
fn the_cores_tally_counts_the_phones_hang_up() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), &disconnected(0x0801));
    assert_eq!(s.core_tally().hang_ups.rows[0], Some((0x13, 1)));
}

#[test]
fn a_sensors_hang_up_leaves_the_phones_link() {
    let mut s = up();
    s.event(Instant(200), PHONE);
    s.event(Instant(250), SENSOR);
    s.event(Instant(300), &disconnected(0x0802));
    s.event(Instant(400), CUT);
    let n = s.observer.snapshots.last().expect("no snapshot");
    assert_eq!(n.links[0].map(|l| l.link.raw()), Some(0x0801));
}

/// A refusal in the reply to the driver's command is the core's operation refused, as the driver
/// answers it, not taken and then failed; a reply that takes it answers it then.
#[test]
fn a_refusal_in_the_commands_reply_is_the_operation_refused() {
    let battery = Goals { power: Power::Battery, phone: PhoneGoal { link: Power::Battery, ..goals().phone }, ..goals() };
    for (reply, refused) in [(vec![0x04, 0x0E, 0x04, 0x01, 0x81, 0xFC, 0x0C], 1), (command_status(0x0C, 0xFC81), 1), (vec![0x04, 0x0E, 0x04, 0x01, 0x81, 0xFC, 0x00], 0)] {
        let mut s = up();
        s.replies();
        s.set_goals(Instant(1_000), battery);
        assert_eq!(s.observer.ops.last(), Some(&(1_000, Op::Advertise(None))));
        let asked = s.observer.ops.len();
        s.command(Instant(1_001), 0xFC81, &[]);
        assert_eq!(s.observer.ops.len(), asked, "nothing more asked before the reply");
        s.event(Instant(1_002), &reply);
        assert_eq!((s.counters().refused, s.counters().divergences, s.counters().failed), (refused, refused, 0), "{reply:02x?}");
    }
}

/// The cancel of an initiation, whose opcode also ends a scan, is the core's cancel: its reply
/// answers that cancel and no operation asked after it, whose own command and reply do.
#[test]
fn a_cancel_answers_no_operation_asked_with_it() {
    use wrist_ble::policy::goals::{ScanGoal, Want};
    use wrist_ble::policy::profile::HEART_RATE;
    use wrist_ble::Millis;
    let strap = Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) }, priority: 0 }), None, None], ..goals() };
    let scan = Goals { scan: Some(ScanGoal { duration: Millis(3000), duty: wrist_ble::ScanDuty::new(64, 48).unwrap() }), ..strap };
    let reply = |code: u16, status: u8| {
        let [lo, hi] = code.to_le_bytes();
        vec![0x04, 0x0E, 0x04, 0x01, lo, hi, status]
    };
    // The scan's interval begins with the cancel's procedure code.
    let scanned: [(u16, &[u8]); 1] = [(0xFC97, &[0x40, 0x00, 0x30, 0x00, 0x01, 0x01])];
    let advertised: [(u16, &[u8]); 2] = [(0xFC81, &[]), (0xFC83, &[0x00, 0xA0, 0x00, 0xA0, 0x00])];
    // The cancel refused is the core's own refusal, no divergence; each later refusal is both.
    for (then, commands, cancel, status, counted) in [(scan, &scanned[..], 0x0C, 0x00, (1, 0)), (scan, &scanned[..], 0x00, 0x0C, (1, 1)), (goals(), &advertised[..], 0x00, 0x0C, (1, 1))] {
        let mut s = up();
        s.replies();
        s.set_goals(Instant(1_000), strap);
        for t in (1_100..6_000).step_by(100) {
            s.advance(Instant(t));
        }
        s.set_goals(Instant(6_000), then);
        assert_eq!(s.observer.ops.last(), Some(&(6_000, Op::CancelConnect)), "held for the driver's cancel");
        s.command(Instant(6_001), 0xFC9D, &[0x40]);
        s.event(Instant(6_002), &reply(0xFC9D, cancel));
        for (i, &(code, params)) in commands.iter().enumerate() {
            let at = 6_003 + 2 * i as u64;
            s.command(Instant(at), code, params);
            s.event(Instant(at + 1), &reply(code, if i + 1 == commands.len() { status } else { 0 }));
        }
        assert_eq!((s.counters().refused, s.counters().divergences), counted, "{then:?}, cancel {cancel:#x}, then {status:#x}");
    }
}

/// A second command after the one whose reply went unrecorded takes the operation as sent.
#[test]
fn a_command_after_an_unanswered_one_takes_it() {
    let battery = Goals { power: Power::Battery, phone: PhoneGoal { link: Power::Battery, ..goals().phone }, ..goals() };
    let mut s = up();
    s.replies();
    s.set_goals(Instant(1_000), battery);
    let asked = s.observer.ops.len();
    s.command(Instant(1_001), 0xFC81, &[]);
    assert_eq!(s.observer.ops.len(), asked);
    s.command(Instant(1_002), 0xFC81, &[]);
    assert_eq!(s.observer.ops.len(), asked + 1, "{:?}", s.observer.ops);
}

/// The chip's events between a command and its reply leave the operation waiting for the reply;
/// another command's reply, or the time past the reply's, takes it as sent.
#[test]
fn only_a_reply_or_its_time_answers_a_held_operation() {
    let battery = Goals { power: Power::Battery, phone: PhoneGoal { link: Power::Battery, ..goals().phone }, ..goals() };
    let completed = [0x04, 0x13, 0x05, 0x01, 0x01, 0x08, 0x01, 0x00];
    let held = || {
        let mut s = up();
        s.replies();
        s.set_goals(Instant(1_000), battery);
        (s.observer.ops.len(), s)
    };
    let (asked, mut s) = held();
    s.command(Instant(1_001), 0xFC81, &[]);
    s.event(Instant(1_002), &completed);
    assert_eq!(s.observer.ops.len(), asked, "an event in between");
    s.event(Instant(1_003), &[0x04, 0x0E, 0x04, 0x01, 0x81, 0xFC, 0x0C]);
    assert_eq!(s.counters().refused, 1);
    let (asked, mut s) = held();
    s.command(Instant(1_001), 0xFC81, &[]);
    s.event(Instant(1_002), REPLY);
    assert_eq!((s.observer.ops.len(), s.counters().refused), (asked + 1, 0), "another command's reply");
    let (asked, mut s) = held();
    s.advance(Instant(1_300));
    assert_eq!(s.observer.ops.len(), asked);
    s.advance(Instant(1_301));
    assert_eq!(s.observer.ops.len(), asked + 1, "past the reply's time");
}

/// The reply to a command for another link answers nothing the core asked of its own.
#[test]
fn a_reply_for_another_link_leaves_the_operation_waiting() {
    let mut s = up();
    s.replies();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    assert_eq!(asks(&s.observer).len(), 1, "{:?}", s.observer.ops);
    s.command(Instant(301), 0xFD81, &[0x02, 0x08, 80, 0, 160, 0, 4, 0, 0x58, 0x02]);
    s.event(Instant(302), &command_status(0x12, 0xFD81));
    assert_eq!(s.counters().refused, 0);
    s.command(Instant(303), 0xFD81, &[0x01, 0x08, 80, 0, 160, 0, 4, 0, 0x58, 0x02]);
    s.event(Instant(304), &command_status(0x12, 0xFD81));
    assert_eq!(s.counters().refused, 1);
}

/// A security request whose command the record lost waits for its own end, not for one that came
/// before it was asked.
#[test]
fn a_request_with_no_command_is_not_ended_by_what_came_before_it() {
    let mut s = up();
    s.replies();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    s.event(Instant(400), &disconnected(0x0801));
    s.event(Instant(10_200), PHONE);
    s.advance(Instant(15_200));
    assert_eq!(s.observer.ops.last().map(|(t, op)| (*t, op.kind())), Some((15_200, OpKind::RequestSecurity)));
    let before = s.counters().timed_out;
    s.advance(Instant(16_000));
    s.advance(Instant(60_000));
    assert_eq!(s.counters().timed_out, before + 1);
}

/// An operation whose end came ahead of its command's reply ends at the reply, as the driver's
/// does, and the core goes on to its next at once; another link's event ends nothing.
#[test]
fn an_end_ahead_of_the_reply_ends_the_operation_at_the_reply() {
    use wrist_ble::policy::goals::Want;
    use wrist_ble::policy::profile::HEART_RATE;
    let other_encrypted = [0x04, 0x08, 0x04, 0x00, 0x02, 0x08, 0x01];
    let pair = |early: &[&[u8]], events: &[&[u8]]| {
        let mut s = up();
        s.replies();
        s.event(Instant(200), PHONE);
        s.advance(Instant(5_200));
        assert_eq!(s.observer.ops.last(), Some(&(5_200, Op::RequestSecurity(ConnHandle::new(0x0801)))));
        for e in early {
            s.event(Instant(5_200), e);
        }
        s.command(Instant(5_201), 0xFC8D, &[0x01, 0x08]);
        let asked = s.observer.ops.len();
        for e in events {
            s.event(Instant(5_202), e);
        }
        assert_eq!(s.observer.ops.len(), asked, "before the reply");
        s.event(Instant(5_203), &command_status(0, 0xFC8D));
        let next = s.observer.ops.get(asked).map(|(t, op)| (*t, op.kind()));
        s.advance(Instant(60_000));
        (next, s.counters().timed_out, s.counters().failed)
    };
    assert_eq!(pair(&[], &[ENCRYPTED]), (Some((5_203, OpKind::UpdateParams)), 0, 0));
    assert_eq!(pair(&[], &[&disconnected(0x0801)]), (Some((5_203, OpKind::Advertise)), 0, 1));
    assert_eq!(pair(&[], &[ENCRYPTED, &disconnected(0x0801)]), (Some((5_203, OpKind::Advertise)), 0, 1), "secured, then gone");
    assert_eq!(pair(&[], &[&other_encrypted]), (None, 1, 0));
    assert_eq!(pair(&[ENCRYPTED], &[]), (None, 1, 0), "secured before its command");

    let mut s = up();
    s.replies();
    for at in [200, 10_200] {
        s.event(Instant(at), PHONE);
        s.advance(Instant(at + 5_000));
        assert_eq!(s.observer.ops.last().map(|(t, op)| (*t, op.kind())), Some((at + 5_000, OpKind::RequestSecurity)));
        s.command(Instant(at + 5_001), 0xFC8D, &[0x01, 0x08]);
        if at == 200 {
            s.event(Instant(5_202), ENCRYPTED);
        }
        s.event(Instant(at + 5_003), &command_status(0, 0xFC8D));
        if at == 200 {
            s.event(Instant(5_204), &disconnected(0x0801));
        }
    }
    let before = s.counters().timed_out;
    s.advance(Instant(60_000));
    assert_eq!(s.counters().timed_out, before + 1, "the first one's end is not the second's");

    let mut s = up();
    s.replies();
    s.event(Instant(200), PHONE);
    s.event(Instant(300), ENCRYPTED);
    s.command(Instant(301), 0xFD81, &[0x01, 0x08, 80, 0, 160, 0, 4, 0, 0x58, 0x02]);
    s.event(Instant(302), &disconnected(0x0801));
    s.event(Instant(303), &command_status(0, 0xFD81));
    assert_eq!(s.observer.ops.last().map(|(t, op)| (*t, op.kind())), Some((303, OpKind::Advertise)));

    let strap = Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) }, priority: 0 }), None, None], ..goals() };
    let mut s = up();
    s.set_goals(Instant(1_000), strap);
    s.replies();
    s.event(Instant(1_500), SENSOR);
    assert_eq!(s.observer.ops.last().map(|(t, op)| (*t, op.kind())), Some((1_500, OpKind::Disconnect)), "{:?}", s.observer.ops);
    let asked = s.observer.ops.len();
    s.command(Instant(1_501), 0xFC93, &[0x02, 0x08, 0x13]);
    s.event(Instant(1_502), &disconnected(0x0802));
    s.event(Instant(1_503), &command_status(0, 0xFC93));
    for t in (1_600..20_000).step_by(100) {
        s.advance(Instant(t));
    }
    assert_eq!(s.observer.ops.get(asked).map(|(t, op)| (*t, op.kind())), Some((11_502, OpKind::Connect)), "{:?}", s.observer.ops);
    assert_eq!((s.counters().timed_out, s.counters().failed), (0, 0));
}

/// The driver reads the bonds while the core asks for them: at once with the chip up, after the
/// backoff when a read failed, and no more once one succeeds.
#[test]
fn the_driver_reads_the_bonds_as_the_core_asks() {
    let mut s = up();
    assert!(s.bonds_due());
    s.bonds_unread(Instant(200));
    assert!(!s.bonds_due());
    assert!(!s.state().pairing.open(s.now()), "closed while unread");
    s.advance(Instant(1_200));
    assert!(s.bonds_due());
    s.bonds(Instant(1_200), 0);
    assert!(!s.bonds_due());
}

/// The pairing window counts down while the core, given nothing to do, does not step.
#[test]
fn the_pairing_window_counts_down_on_a_quiet_radio() {
    let left = |s: &Shadow<Log>, at| s.status(Instant(at)).pairing;
    let open = |ms| Admission::Open { left: Some(Millis(ms)) };
    let mut s = up();
    s.bonds(Instant(200), 1);
    s.pairing(Instant(1_000), true);
    let steps = s.observer.steps;
    assert_eq!(left(&s, 1_000), open(180_000));
    assert_eq!(left(&s, 87_000), open(94_000));
    assert_eq!(left(&s, 181_000), Admission::Locked);
    assert_eq!(left(&s, 500), open(180_000), "no earlier than the core's own time");
    assert_eq!((s.now(), s.observer.steps), (Instant(1_000), steps), "reading it steps nothing");
}

/// An initiation that fails as the driver cancels it ends the core's connection, as it ends the
/// driver's, though the chip refuses the cancel: alone, and after the phone's security request
/// went out past it.
#[test]
fn an_initiation_that_fails_beside_its_cancel_ends() {
    use wrist_ble::policy::goals::Want;
    use wrist_ble::policy::profile::HEART_RATE;
    use wrist_bluenrg2::commands::command_for;
    use wrist_bluenrg2::events::Translator;
    let strap = Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) }, priority: 0 }), None, None], ..goals() };
    let reply = |code: u16, status: u8| {
        let [lo, hi] = code.to_le_bytes();
        vec![0x04, 0x0E, 0x04, 0x01, lo, hi, status]
    };
    let t = Translator::new(INFO);
    // Each operation the core asks sent and taken at once, but the cancel.
    let drive = |s: &mut Shadow<Log>, seen: &mut usize, at: u64| {
        while let Some(&(_, op)) = s.observer.ops.get(*seen) {
            *seen += 1;
            if op != Op::CancelConnect {
                let c = command_for(&op, wrist_bluenrg2::commands::Name::new(b"UNA").unwrap(), &t).expect("a command");
                s.command(Instant(at), c.opcode, c.params());
                s.event(Instant(at), &if matches!(c.opcode, 0xFC9C | 0xFC8D) { command_status(0x00, c.opcode) } else { reply(c.opcode, 0x00) });
            }
        }
    };
    for phone in [false, true] {
        let mut s = up();
        s.replies();
        let mut seen = s.observer.ops.len();
        s.set_goals(Instant(1_000), strap);
        for at in (1_000..8_000).step_by(100) {
            if phone && at == 2_000 {
                s.event(Instant(at), &[0x04, 0x3E, 0x13, 0x01, 0x00, 0x01, 0x08, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x24, 0x00, 0x00, 0x00, 0xF4, 0x01, 0x00]);
            }
            s.advance(Instant(at));
            drive(&mut s, &mut seen, at + 1);
            if phone && at == 7_100 {
                // Encrypted, then the phone's pairing done.
                s.event(Instant(7_150), &[0x04, 0x08, 0x04, 0x00, 0x01, 0x08, 0x01]);
                drive(&mut s, &mut seen, 7_151);
                s.event(Instant(7_200), &[0x04, 0xFF, 0x06, 0x00, 0x08, 0x01, 0x08, 0x00, 0x00]);
            }
        }
        assert_eq!(s.observer.ops.iter().any(|(_, op)| op.kind() == OpKind::RequestSecurity), phone, "{:?}", s.observer.ops);
        assert!(s.core_in_flight().any(|p| p.op.kind() == OpKind::Connect), "{:?}", s.observer.ops);
        s.set_goals(Instant(8_000), goals());
        s.command(Instant(8_001), 0xFC9D, &[0x40]);
        // LE Connection Complete, 0x3E: none formed.
        s.event(Instant(8_002), &[0x04, 0x3E, 0x13, 0x01, 0x3E, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        s.event(Instant(8_003), &reply(0xFC9D, 0x0C));
        assert!(!s.core_in_flight().any(|p| p.op.kind() == OpKind::Connect), "phone {phone}: {:?}", s.observer.ops);
    }
}

/// A procedure the driver gathers, or an answer to a peripheral's parameter request, sent between
/// the core's held operation and the driver's command for it, leaves that operation held for its
/// own reply.
#[test]
fn a_command_held_for_nothing_leaves_the_held_operation_held() {
    let battery = Goals { power: Power::Battery, phone: PhoneGoal { link: Power::Battery, ..goals().phone }, ..goals() };
    // A read on the strap's link, and the answer to its request (identifier 7), each with its reply.
    let read: (u16, &[u8], Vec<u8>) = (0xFD18, &[0x02, 0x08, 0x12, 0x00], command_status(0x00, 0xFD18));
    let answer: (u16, &[u8], Vec<u8>) = (0xFD82, &[0x02, 0x08, 144, 0, 176, 0, 0, 0, 0x58, 0x02, 0, 0, 0, 0, 7, 0x01], vec![0x04, 0x0E, 0x04, 0x01, 0x82, 0xFD, 0x00]);
    for (code, params, reply) in [read, answer] {
        let mut s = up();
        s.replies();
        s.set_goals(Instant(1_000), battery);
        assert_eq!(s.observer.ops.last(), Some(&(1_000, Op::Advertise(None))));
        let asked = s.observer.ops.len();
        s.command(Instant(1_001), code, params);
        s.event(Instant(1_001), &reply);
        s.command(Instant(1_002), 0xFC81, &[]);
        s.event(Instant(1_003), &[0x04, 0x0E, 0x04, 0x01, 0x81, 0xFC, 0x0C]);
        assert_eq!(s.observer.ops.get(asked), Some(&(1_003, Op::Advertise(None))), "{code:04X}: refused, and asked again");
    }
}
