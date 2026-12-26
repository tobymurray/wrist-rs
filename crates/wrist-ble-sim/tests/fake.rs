//! The fake chip against the captures and the scheduler it shares.

use wrist_ble::{
    Activities, AdvParams, Cccd, Change, CharRef, ConnHandle, ConnParams, DiscoverWhat, Duration, FailureKind, Instant, LeConnRole, LinkParams, Millis, Op, Outcome,
    PairingStep, ParamRange, RadioEvent, Radio, ResetCause, ScanParams, SchedKind, ServerTable, Reason,
};
use wrist_ble::Lost;
use std::path::Path;

use bluenrg2::{BleStatus, Event};
use wrist_ble_sim::capture::stamped;
use wrist_bluenrg2::shadow::record::Record;
use wrist_ble_sim::fake::{Fake, Note, CONSOLE};
use wrist_ble_sim::now;
use wrist_bluenrg2::Scheduler;
use wrist_ble_sim::peers::{Answers, Keys, Os, Phone, Sensor};

const ADV_100: AdvParams = AdvParams { interval: wrist_ble::AdvInterval::new(160, 160).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };
const ADV_995: AdvParams = AdvParams { interval: wrist_ble::AdvInterval::new(1592, 1592).unwrap(), admits: Some(wrist_ble::Admits::Anyone) };

fn conn(units: u16) -> ConnParams {
    range(units, units)
}

fn range(min: u16, max: u16) -> ConnParams {
    ConnParams::new(min, max, 0, 400, 4).unwrap()
}

fn ready(seed: u64) -> Fake {
    let mut f = Fake::new(seed);
    f.start();
    assert!(matches!(f.advance(Instant(5_000)), Some((_, RadioEvent::Ready(_)))));
    f
}

/// Every event up to `until`, with its time.
fn run(f: &mut Fake, until: u64) -> Vec<(Instant, RadioEvent)> {
    std::iter::from_fn(|| f.advance(Instant(until))).collect()
}

fn kinds(events: &[(Instant, RadioEvent)]) -> Vec<&'static str> {
    events
        .iter()
        .map(|(_, e)| match e {
            RadioEvent::LinkUp { .. } => "connected",
            RadioEvent::DataLength { .. } => "data-length",
            RadioEvent::Pairing(p) if p.step == PairingStep::Complete => "paired",
            RadioEvent::Pairing(_) => "pairing",
            RadioEvent::Encryption { on: Ok(true), .. } => "encrypted",
            RadioEvent::Encryption { on: Ok(false), .. } => "not-encrypted",
            RadioEvent::Encryption { on: Err(_), .. } => "encryption-failed",
            RadioEvent::Mtu(..) => "mtu",
            RadioEvent::ServerSubscribe { .. } => "subscribed",
            RadioEvent::LinkDown { .. } => "disconnected",
            RadioEvent::Done(..) => "done",
            RadioEvent::Params { .. } => "params",
            RadioEvent::BondLost => "bond-lost",
            _ => "other",
        })
        .collect()
}

/// Events up to and including the one `stop` picks, which it returns.
fn until<T>(f: &mut Fake, mut stop: impl FnMut(&RadioEvent) -> Option<T>) -> (Instant, T) {
    loop {
        let (at, e) = f.advance(Instant(u64::MAX)).expect("it happened");
        if let Some(t) = stop(&e) {
            return (at, t);
        }
    }
}

fn link_up(events: &[(Instant, RadioEvent)]) -> (Instant, ConnHandle) {
    events.iter().find_map(|(at, e)| if let RadioEvent::LinkUp { link, .. } = e { Some((*at, *link)) } else { None }).unwrap()
}

#[test]
fn a_bonded_phone_reconnects_as_btmon_saw_it_from_the_host() {
    for seed in 0..20 {
        let mut f = ready(seed);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(Phone::new(Os::Linux, 1));
        let events = run(&mut f, 5_000);
        let shown: Vec<_> = kinds(&events).into_iter().filter(|k| *k != "done").collect();
        assert_eq!(shown, ["connected", "data-length", "paired", "encrypted", "mtu", "subscribed"], "seed {seed}");
        assert_eq!(f.advertising(), None);
        let (up, _) = link_up(&events);
        let encrypted = events.iter().find(|(_, e)| matches!(e, RadioEvent::Encryption { .. })).unwrap().0;
        let took = encrypted.since(up);
        let (lo, hi) = bluez_encrypts();
        assert!((lo..=hi).contains(&took), "{took:?}");
    }
}

/// The shortest and longest time to encryption the capture shows.
fn bluez_encrypts() -> (Millis, Millis) {
    let fixture = include_str!("../fixtures/bluez-reconnects.txt");
    let ms: Vec<u32> = fixture.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split(' ').nth(1)?.parse().ok()).collect();
    assert!(ms.len() > 40);
    (Millis(*ms.iter().min().unwrap()), Millis(*ms.iter().max().unwrap()))
}

/// Milliseconds from each link's connection to its data length change in the traces named
/// `prefix*`, of the links that connected at `units` and stayed there until it.
fn captured_data_length(prefix: &str, units: u16) -> Vec<u64> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces");
    let mut took = Vec::new();
    for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut up = Vec::new();
        for t in text.lines().filter_map(|l| Record::read(stamped(l)?.text)).filter(|t| t.kind == b'e') {
            match bluenrg2::parse(t.bytes()) {
                Event::LeConnectionComplete { handle, timing: Some(timing), .. } if timing.conn_interval.as_u16() == units => up.push((handle, t.ms)),
                Event::LeDataLengthChange { handle, .. } => {
                    if let Some(i) = up.iter().position(|(h, _)| *h == handle) {
                        took.push(t.ms - up.remove(i).1);
                    }
                }
                Event::LeConnectionUpdateComplete { handle, conn_interval, .. } if conn_interval.as_u16() != units => up.retain(|(h, _)| *h != handle),
                Event::DisconnectionComplete { handle, .. } => up.retain(|(h, _)| *h != handle),
                _ => {}
            }
        }
    }
    took
}

/// Each phone's data length changes as long after it connects as the captures show, anywhere in
/// that window.
#[test]
fn a_phones_data_length_changes_when_the_captures_show() {
    let reconnects: Vec<u64> = include_str!("../fixtures/bluez-reconnects.txt").lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split(' ').next()?.parse().ok()).collect();
    let shown = |seed, os| {
        let mut f = ready(seed);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(Phone::new(os, 1));
        let events = run(&mut f, 5_000);
        let (up, _) = link_up(&events);
        events.iter().find(|(_, e)| matches!(e, RadioEvent::DataLength { .. })).map(|(at, _)| u64::from(at.since(up).0))
    };
    assert_eq!(captured_data_length("android17-", 15), []);
    assert!((0..8).all(|seed| shown(seed, Os::Android17).is_none()));
    for (os, prefix, units) in [(Os::Linux, "bluez-", 24), (Os::Android, "android14-", 36), (Os::Mac, "mac-", 24)] {
        let mut seen = captured_data_length(prefix, units);
        if os == Os::Linux {
            seen.extend(&reconnects);
        }
        assert!(seen.len() >= 4, "{os:?}: {seen:?}");
        let (lo, hi) = (*seen.iter().min().unwrap(), *seen.iter().max().unwrap());
        let took: Vec<u64> = (0..32).map(|seed| shown(seed, os).unwrap()).collect();
        let (min, max) = (*took.iter().min().unwrap(), *took.iter().max().unwrap());
        assert!(lo <= min && max <= hi && min - lo <= (hi - lo) / 8 && hi - max <= (hi - lo) / 8, "{os:?}: {took:?} against {lo}..={hi}");
    }
}

/// The phone links in the traces named `prefix*`: each connection's parameters, and each data
/// length change's payload from the phone, in octets and on air.
fn captured_phone_links(prefix: &str) -> (Vec<LinkParams>, Vec<(u16, u16)>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/traces");
    let (mut links, mut sends) = (Vec::new(), Vec::new());
    for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for t in text.lines().filter_map(|l| Record::read(stamped(l)?.text)).filter(|t| t.kind == b'e') {
            match bluenrg2::parse(t.bytes()) {
                Event::LeConnectionComplete { role: LeConnRole::Peripheral, timing: Some(timing), .. } => links.push(LinkParams {
                    interval: Duration::from_u16(timing.conn_interval.as_u16()),
                    latency: timing.peripheral_latency,
                    timeout: Duration::from_u16(timing.supervision_timeout.as_u16()),
                }),
                Event::LeDataLengthChange { max_rx_octets, max_rx_time, .. } => sends.push((max_rx_octets, max_rx_time)),
                _ => {}
            }
        }
    }
    (links, sends)
}

/// Each phone connects as its captures show most often, and sends what every one shows.
#[test]
fn a_phone_connects_and_sends_as_its_captures_show() {
    for (os, prefix) in [(Os::Linux, "bluez-"), (Os::Android, "android14-"), (Os::Android17, "android17-"), (Os::Mac, "mac-")] {
        let (links, mut sends) = captured_phone_links(prefix);
        let most = *links.iter().max_by_key(|l| links.iter().filter(|k| k == l).count()).unwrap();
        sends.dedup();
        for seed in 0..4 {
            let mut f = ready(seed);
            f.submit(Op::Advertise(Some(ADV_100))).unwrap();
            f.phone_arrives(Phone::new(os, 1));
            let events = run(&mut f, 5_000);
            let params = events.iter().find_map(|(_, e)| if let RadioEvent::LinkUp { params, .. } = e { *params } else { None });
            assert_eq!(params, Some(most), "{os:?}");
            let sent: Vec<(u16, u16)> = events.iter().filter_map(|(_, e)| if let RadioEvent::DataLength { rx, rx_time, .. } = e { Some((*rx, u16::try_from(rx_time.0).unwrap())) } else { None }).collect();
            assert_eq!(sent, sends, "{os:?}");
        }
    }
}

#[test]
fn advertising_is_refused_while_initiating() {
    let mut f = ready(1);
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    let r = f.submit(Op::Advertise(Some(ADV_995)));
    assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::ModeExclusion, 0x0C)));
}

#[test]
fn a_cancelled_connection_ends_the_initiation() {
    let mut f = ready(1);
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    f.submit(Op::CancelConnect).unwrap();
    assert!(f.submit(Op::Advertise(Some(ADV_995))).is_ok());
}

#[test]
fn a_slow_central_link_reports_its_data_length_two_intervals_in() {
    let mut f = ready(1);
    f.sensor_on(Sensor::strap(1));
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(160))).unwrap();
    let (up, link) = until(&mut f, |e| match e {
        RadioEvent::LinkUp { link, .. } => Some(*link),
        _ => None,
    });
    let (at, ()) = until(&mut f, |e| matches!(e, RadioEvent::DataLength { link: l, .. } if *l == link).then_some(()));
    assert_eq!(at.0 - up.0, 400, "two 200 ms intervals");
}

#[test]
fn a_refusal_carries_the_chips_code() {
    let mut f = ready(1);
    f.sensor_on(Sensor::strap(1));
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(28))).unwrap();
    run(&mut f, 2_000);
    let r = f.submit(Op::Advertise(Some(AdvParams { interval: wrist_ble::AdvInterval::new(1636, 1636).unwrap(), admits: Some(wrist_ble::Admits::Anyone) })));
    assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::Schedule(SchedKind::IntervalTooLarge), 0x85)));
}

#[test]
fn a_phones_second_interval_ask_is_refused_busy_as_the_driver_reads_the_chips_code() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Mac, 1));
    let (_, link) = link_up(&run(&mut f, 5_000));
    let ask = Op::UpdateParams(link, range(12, 24));
    f.submit(ask).unwrap();
    let refused = f.submit(ask).unwrap_err();
    assert_eq!((refused.kind, refused.native), (FailureKind::Busy, 0x46));
    assert_eq!(wrist_bluenrg2::ops::refused(&ask, Some(LeConnRole::Peripheral), BleStatus::NOT_ALLOWED), refused);
}

/// As the chip does (HARDWARE.md): the central's answer ends the ask, and the next is taken before
/// the first's update completes.
#[test]
fn a_phones_answer_ends_the_ask_and_frees_the_chip_for_the_next() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Mac, 1));
    let (_, link) = link_up(&run(&mut f, 5_000));
    let ask = Op::UpdateParams(link, range(12, 24));
    let id = f.submit(ask).unwrap();
    let (_, accepted) = until(&mut f, |e| if let RadioEvent::ParamsAnswered { link: l, accepted } = e { Some((*l, *accepted)) } else { None });
    assert_eq!(accepted, (link, true));
    assert_eq!(f.advance(Instant(u64::MAX)).map(|(_, e)| e), Some(RadioEvent::Done(id, Ok(Outcome::Done))));
    let next = Op::UpdateParams(link, range(80, 160));
    assert!(f.submit(next).is_ok(), "taken before the first's update completes");
    let (_, first) = until(&mut f, |e| if let RadioEvent::Params { result: Ok(p), .. } = e { Some(*p) } else { None });
    assert_eq!(first.interval, Duration::from_u16(24), "the first ask's update");
}

/// A central that refuses answers so, and no update follows.
#[test]
fn a_phones_refusal_is_its_answer_and_nothing_follows() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { asks: Answers::Refuses, ..Phone::new(Os::Linux, 1) });
    let (_, link) = link_up(&run(&mut f, 5_000));
    let ask = Op::UpdateParams(link, range(12, 24));
    f.submit(ask).unwrap();
    let end = f.now().0 + 10_000;
    let after = run(&mut f, end);
    let answers: Vec<_> = after.iter().filter(|(_, e)| matches!(e, RadioEvent::ParamsAnswered { .. } | RadioEvent::Params { .. } | RadioEvent::Done(..))).map(|(_, e)| *e).collect();
    assert_eq!(answers, [RadioEvent::ParamsAnswered { link, accepted: false }]);
    assert!(f.submit(ask).is_ok());
}

/// A central that never answers leaves the chip to give up, and then to refuse any other ask on
/// that link (HARDWARE.md).
#[test]
fn a_phone_that_never_answers_ends_in_the_chips_timeout() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { asks: Answers::Ignores, ..Phone::new(Os::Linux, 1) });
    let (_, link) = link_up(&run(&mut f, 5_000));
    let ask = Op::UpdateParams(link, range(12, 24));
    f.submit(ask).unwrap();
    let asked = f.now().0;
    assert!(f.submit(ask).is_err(), "one request at a time");
    let after = run(&mut f, asked + 40_000);
    let ends: Vec<_> = after.iter().filter(|(_, e)| matches!(e, RadioEvent::ParamsAnswered { .. } | RadioEvent::ParamsUnanswered { .. } | RadioEvent::Params { .. } | RadioEvent::Done(..))).collect();
    assert_eq!(ends.iter().map(|(_, e)| *e).collect::<Vec<_>>(), [RadioEvent::ParamsUnanswered { link }]);
    let waited = ends[0].0 .0 - asked;
    assert!((30_000..=30_000 + 30).contains(&waited), "the chip's 30 s from the next connection event: {waited} ms");
    assert_eq!(f.submit(ask).map_err(|e| e.native), Err(0x42));
}

/// A phone's update, once applied, no longer holds the link: a central start after it crosses
/// nothing.
#[test]
fn a_phones_applied_update_frees_the_link_for_a_central_start() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Linux, 1));
    let (_, link) = link_up(&run(&mut f, 5_000));
    f.submit(Op::UpdateParams(link, conn(24))).unwrap();
    until(&mut f, |e| matches!(e, RadioEvent::Params { result: Ok(_), .. }).then_some(()));
    f.sensor_on(Sensor::strap(1));
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    assert!(!f.notes.iter().any(|(_, n)| matches!(n, Note::CentralInUpdate(_))), "{:?}", f.notes);
}

#[test]
fn a_link_out_beside_advertising_at_seven_links_is_refused_as_the_driver_reads_the_chip() {
    let mut f = ready(1);
    let connect = |n| Op::Connect(Sensor::strap(n).addr, conn(84));
    for n in 1..=8 {
        f.sensor_on(Sensor::strap(n));
    }
    for n in 1..=7 {
        f.submit(connect(n)).unwrap();
        until(&mut f, |e| matches!(e, RadioEvent::LinkUp { .. }).then_some(()));
    }
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    assert_eq!(f.submit(connect(8)), Err(wrist_bluenrg2::ops::refused(&connect(8), None, BleStatus::FAILED)));
    assert!(f.advertising().is_some());
    f.submit(Op::Advertise(None)).unwrap();
    f.submit(connect(8)).unwrap();
}

/// Each refusal the fake makes is the one the driver makes of the chip's code, so the core reads
/// the fake as it reads the chip.
#[test]
fn every_refusal_reads_as_the_driver_reads_the_chips_code() {
    use wrist_bluenrg2::driver::Unanswered;
    use wrist_bluenrg2::ops::{refused, unanswered};
    let mut off = Fake::new(1);
    assert_eq!(off.submit(Op::Advertise(Some(ADV_100))), Err(unanswered(Unanswered::NotTaken)), "a chip not up takes nothing");

    let mut f = ready(1);
    assert_eq!(f.submit(Op::CancelConnect), Err(refused(&Op::CancelConnect, None, BleStatus::NOT_ALLOWED)));
    assert_eq!(f.submit(Op::Advertise(None)), Err(refused(&Op::Advertise(None), None, BleStatus::NOT_ALLOWED)));
    f.sensor_on(Sensor::strap(1));
    let connect = Op::Connect(Sensor::strap(1).addr, conn(40));
    f.submit(connect).unwrap();
    assert_eq!(f.submit(connect), Err(refused(&connect, None, BleStatus::NOT_ALLOWED)));
    let (_, link) = until(&mut f, |e| match e {
        RadioEvent::LinkUp { link, .. } => Some(*link),
        _ => None,
    });
    let ask = Op::UpdateParams(link, conn(80));
    f.submit(ask).unwrap();
    let again = f.submit(ask).unwrap_err();
    assert_eq!((again, again.kind), (refused(&ask, Some(LeConnRole::Central), BleStatus::COMMAND_DISALLOWED), FailureKind::Busy), "a central's second update");
}

const SCAN_30: ScanParams = ScanParams { duty: wrist_ble::ScanDuty::new(160, 32).unwrap(), active: false, duration: Millis::secs(30) };

/// The events after the first `ScanDone`.
fn after_scan_done(events: &[(Instant, RadioEvent)]) -> Option<&[(Instant, RadioEvent)]> {
    let i = events.iter().position(|(_, e)| *e == RadioEvent::ScanDone)?;
    Some(&events[i + 1..])
}

#[test]
fn a_discovery_ends_by_itself_at_10_2_s() {
    let mut f = ready(1);
    f.sensor_on(Sensor::strap(1));
    let t0 = f.now();
    f.submit(Op::Scan(Some(SCAN_30))).unwrap();
    let events = run(&mut f, 40_000);
    let done = events.iter().find(|(_, e)| *e == RadioEvent::ScanDone).unwrap();
    assert_eq!(done.0.since(t0), Millis(10_200));
    assert!(!after_scan_done(&events).unwrap().iter().any(|(_, e)| matches!(e, RadioEvent::Report(_))));
    assert_eq!(f.activities().scanning, None);
}

#[test]
fn a_discovery_restarted_runs_its_own_time() {
    let mut f = ready(1);
    f.submit(Op::Scan(Some(SCAN_30))).unwrap();
    run(&mut f, 2_000);
    f.submit(Op::Scan(None)).unwrap();
    run(&mut f, 3_000);
    let t0 = f.now();
    f.submit(Op::Scan(Some(SCAN_30))).unwrap();
    let done = run(&mut f, 40_000).into_iter().find(|(_, e)| *e == RadioEvent::ScanDone).unwrap();
    assert_eq!(done.0.since(t0), Millis(10_200));
}

#[test]
fn a_stopped_discovery_reports_nothing_more() {
    let mut f = ready(1);
    f.sensor_on(Sensor::strap(1));
    f.submit(Op::Scan(Some(SCAN_30))).unwrap();
    assert!(run(&mut f, 2_000).iter().any(|(_, e)| matches!(e, RadioEvent::Report(_))));
    f.submit(Op::Scan(None)).unwrap();
    let events = run(&mut f, 40_000);
    assert!(!after_scan_done(&events).unwrap().iter().any(|(_, e)| matches!(e, RadioEvent::Report(_))));
    assert_eq!(f.activities().scanning, None);
}

#[test]
fn an_answer_to_a_peers_request_moves_nothing_and_only_a_refusal_goes_on_air_as_one() {
    for kept in [None, Some(LinkParams { interval: Duration::from_u16(40), latency: 0, timeout: Duration::from_u16(400) })] {
        let mut f = ready(1);
        let range = ParamRange { interval_min: Duration::from_u16(144), interval_max: Duration::from_u16(176), latency: 0, timeout: Duration::from_u16(600) };
        f.sensor_on(Sensor { asks: Some((Millis::secs(1), range)), ..Sensor::strap(1) });
        f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
        let events = run(&mut f, 3_000);
        let link = events.iter().find_map(|(_, e)| if let RadioEvent::PeerParamRequest { link, .. } = e { Some(*link) } else { None }).unwrap();
        f.submit(Op::AnswerParamRequest(link, kept)).unwrap();
        let after = run(&mut f, 10_000);
        assert!(!after.iter().any(|(_, e)| matches!(e, RadioEvent::Params { .. })), "{kept:?}");
        assert_eq!(f.notes.iter().any(|(_, n)| *n == Note::RejectedOnAir(link)), kept.is_none());
    }
}

#[test]
fn a_second_link_to_a_connected_peer_fails_to_establish() {
    let mut f = ready(1);
    let s = Sensor::strap(1);
    f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    run(&mut f, 2_000);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let events = run(&mut f, 4_000);
    let (up, link) = link_up(&events);
    let down = events.iter().find(|(_, e)| matches!(e, RadioEvent::LinkDown { link: l, .. } if *l == link)).unwrap();
    assert_eq!(down.1, RadioEvent::LinkDown { link, reason: Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT });
    assert_eq!(down.0.since(up), Millis(6 * 50));
}

#[test]
fn some_first_connections_fail_to_establish() {
    let mut failed = 0;
    for seed in 0..300 {
        let mut f = ready(seed);
        let s = Sensor { not_established_permille: 200, ..Sensor::strap(1) };
        f.sensor_on(s);
        f.submit(Op::Connect(s.addr, conn(40))).unwrap();
        failed += usize::from(run(&mut f, 3_000).iter().any(|(_, e)| matches!(e, RadioEvent::LinkDown { reason: Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT, .. })));
    }
    assert!((40..80).contains(&failed), "{failed}");
}

#[test]
fn a_procedure_across_encryption_ends_the_link_with_a_mic_failure() {
    let mut f = ready(3);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { console: false, ..Phone::new(Os::Mac, 1) });
    let events = run(&mut f, 1_000);
    let (_, link) = link_up(&events);
    assert!(kinds(&events).contains(&"encrypted"));
    f.phone_leaves(0);
    run(&mut f, 2_000);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { console: false, ..Phone::new(Os::Mac, 1) });
    let first = loop {
        let (at, e) = f.advance(Instant(10_000)).unwrap();
        if let RadioEvent::LinkUp { link, .. } = e {
            break (at, link);
        }
    };
    assert_ne!(first.1, link);
    let ask = range(12, 24);
    f.submit(Op::UpdateParams(first.1, ask)).unwrap();
    let events = run(&mut f, 12_000);
    assert!(events.iter().any(|(_, e)| *e == RadioEvent::LinkDown { link: first.1, reason: Reason::CONN_TERMINATED_DUE_TO_MIC_FAILURE }), "{events:?}");
    assert!(f.notes.iter().any(|(_, n)| *n == Note::CrossedEncryption(first.1)));
}

#[test]
fn a_phone_that_lost_its_bond_is_reported_before_its_pairing_fails() {
    let mut f = ready(5);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { keys: Keys::PhoneLost, ..Phone::new(Os::Android, 2) });
    let (_, link) = until(&mut f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None });
    let unasked = kinds(&run(&mut f, 5_000));
    assert!(!unasked.contains(&"bond-lost") && !unasked.contains(&"pairing"), "{unasked:?}");
    f.submit(Op::RequestSecurity(link)).unwrap();
    let order: Vec<_> = kinds(&run(&mut f, 10_000)).into_iter().filter(|k| ["bond-lost", "pairing"].contains(k)).collect();
    assert_eq!(order, ["bond-lost", "pairing"]);
}

#[test]
fn a_new_phone_is_refused_only_beside_an_encrypted_one() {
    for (first, refused) in [(Phone::new(Os::Linux, 1), true), (Phone { encrypts_unasked: false, ..Phone::new(Os::Linux, 1) }, false)] {
        let mut f = ready(5);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(first);
        run(&mut f, 10_000);
        let new = f.phone_joins(Phone { keys: Keys::None, ..Phone::new(Os::Mac, 2) });
        f.submit(Op::RequestSecurity(f.link_of(new).unwrap())).unwrap();
        let (_, step) = until(&mut f, |e| if let RadioEvent::Pairing(p) = e { Some(p.step) } else { None });
        assert_eq!(step == PairingStep::Failed(Some(Reason(0x08))), refused, "{step:?}");
    }
}

#[test]
fn a_phone_whose_bond_the_chip_lost_stays_up_unencrypted() {
    let mut f = ready(5);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { keys: Keys::ChipLost, ..Phone::new(Os::Android, 2) });
    let shown: Vec<_> = kinds(&run(&mut f, 5_000)).into_iter().filter(|k| *k != "done" && *k != "params").collect();
    assert_eq!(shown, ["connected", "data-length", "encryption-failed"]);
    assert_eq!(f.phone_link().map(|(_, enc)| enc), Some(false));
}

#[test]
fn a_new_phone_pairs_by_numeric_comparison() {
    let mut f = ready(6);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Linux, 3) });
    let events = run(&mut f, 3_000);
    let (_, link) = link_up(&events);
    f.submit(Op::RequestSecurity(link)).unwrap();
    let value = run(&mut f, 4_000).into_iter().find_map(|(_, e)| if let RadioEvent::Pairing(p) = e { if let PairingStep::Numeric(v) = p.step { Some(v) } else { None } } else { None });
    assert!(value.is_some());
    f.submit(Op::ConfirmNumeric(link, true)).unwrap();
    let shown: Vec<_> = kinds(&run(&mut f, 12_000)).into_iter().filter(|k| *k != "done").collect();
    assert_eq!(shown, ["encrypted", "mtu", "paired", "subscribed"]);
}

/// Each interval the phone's link takes, with when, after it connects.
fn intervals(seed: u64, phone: Phone, asks: &[(u64, ConnParams)], until: u64) -> Vec<(u64, u16)> {
    let mut f = ready(seed);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(phone);
    let (up, link) = until_up(&mut f);
    let mut events = Vec::new();
    for &(after, params) in asks {
        events.extend(run(&mut f, up.0 + after));
        f.submit(Op::UpdateParams(link, params)).unwrap();
    }
    events.extend(run(&mut f, up.0 + until));
    events
        .iter()
        .filter_map(|(t, e)| match e {
            RadioEvent::Params { result: Ok(p), .. } => Some((t.since(up).0.into(), p.interval.as_u16())),
            _ => None,
        })
        .collect()
}

fn until_up(f: &mut Fake) -> (Instant, ConnHandle) {
    until(f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None })
}

/// The phone runs its own update and this device's one at a time, and its short run at 7.5 ms
/// goes back to what this device was granted, whenever it asked.
#[test]
fn a_phones_own_update_and_the_watchs_run_in_turn() {
    let battery = range(80, 160);
    for seed in 0..8 {
        for after in (300..1_600).step_by(10) {
            let seen = intervals(seed, Phone { keys: Keys::None, ..Phone::new(Os::Android, 4) }, &[(after, battery)], 6_000);
            assert_eq!(seen.last().map(|&(_, iv)| iv), Some(156), "seed {seed}, asked at {after}: {seen:?}");
            assert!(seen.iter().any(|&(_, iv)| iv == 6), "seed {seed}, asked at {after}: {seen:?}");
            // Each starts once the one before is in, and takes six events at its interval.
            for pair in seen.windows(2) {
                let ((at, units), (next, _)) = (pair[0], pair[1]);
                assert!(next - at >= u64::from(units) * 5 / 4 * 6, "seed {seed}, asked at {after}: {seen:?}");
            }
        }
    }
}

/// Android's short run at 7.5 ms waits for the watch's granted updates, and goes back on time after.
#[test]
fn a_phones_short_run_goes_back_after_the_watchs_updates() {
    let battery = range(80, 160);
    let cable = range(12, 24);
    for seed in 0..4 {
        for after in (450..1_200).step_by(10) {
            let seen = intervals(seed, Phone { keys: Keys::None, ..Phone::new(Os::Android, 4) }, &[(350, battery), (after, cable)], 6_000);
            assert_eq!(seen.last().map(|&(_, iv)| iv), Some(24), "seed {seed}, asked again at {after}: {seen:?}");
            // 7.5 ms goes on air once the update before it is in, and holds at most 340 ms.
            let fast = seen.iter().position(|&(_, iv)| iv == 6).unwrap();
            let ((before, units), (at, _), (back, _)) = (seen[fast - 1], seen[fast], seen[fast + 1]);
            assert!(at - before >= u64::from(units) * 5 / 4 * 6 && back - at <= 340, "seed {seed}, asked again at {after}: {seen:?}");
        }
    }
}

/// The watch's grants go on air one at a time and in the order asked, however they bunch up.
#[test]
fn the_watchs_grants_apply_in_the_order_asked() {
    let battery = range(80, 160);
    let cable = range(12, 24);
    for seed in 0..4 {
        for first in (300..1_000).step_by(10) {
            let seen = intervals(seed, Phone { keys: Keys::None, ..Phone::new(Os::Android, 4) }, &[(first, battery), (first + 50, cable)], 6_000);
            assert_eq!(seen.last().map(|&(_, iv)| iv), Some(24), "seed {seed}, asked at {first}: {seen:?}");
            for pair in seen.windows(2) {
                let ((at, units), (next, _)) = (pair[0], pair[1]);
                assert!(next - at >= u64::from(units) * 5 / 4 * 6, "seed {seed}, asked at {first}: {seen:?}");
            }
        }
    }
}

/// A phone starts no update of its own while encryption starts on its link.
#[test]
fn a_phones_own_update_waits_for_encryption() {
    for seed in 0..32 {
        let mut f = ready(seed);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(Phone { keys: Keys::ChipLost, ..Phone::new(Os::Android, 4) });
        let events = run(&mut f, 3_000);
        let ended = events.iter().find(|(_, e)| matches!(e, RadioEvent::Encryption { .. })).unwrap().0;
        let fast = events.iter().find(|(_, e)| matches!(e, RadioEvent::Params { result: Ok(p), .. } if p.interval.as_u16() == 6)).unwrap().0;
        assert!(fast.since(ended).0 >= 6 * 45, "seed {seed}: encrypted at {ended:?}, 7.5 ms at {fast:?}");
    }
}

/// Android 17 connects at 18.75 ms and moves itself to 48.75 ms about a second in, or a third of
/// one bonded, never to 7.5 ms (`fixtures/traces/android17-bond-not-recognised.log`).
#[test]
fn an_android_17_phone_moves_itself_to_48_75_ms() {
    let mut unbonded = Vec::new();
    for seed in 0..16 {
        for (keys, lo, hi) in [(Keys::None, 977, 991), (Keys::Bonded, 321, 321)] {
            let phone = Phone { keys, ..Phone::new(Os::Android17, 4) };
            let mut f = ready(seed);
            f.submit(Op::Advertise(Some(ADV_100))).unwrap();
            f.phone_arrives(phone);
            let events = run(&mut f, 3_000);
            let up = events.iter().find_map(|(_, e)| if let RadioEvent::LinkUp { params, .. } = e { *params } else { None });
            assert_eq!(up.map(|p| p.interval.as_u16()), Some(15));
            let seen = intervals(seed, phone, &[], 3_000);
            assert!(matches!(seen[..], [(at, 39)] if (lo..=hi).contains(&at)), "seed {seed} {keys:?}: {seen:?}");
            if keys == Keys::None {
                unbonded.push(seen[0].0);
            }
        }
    }
    assert!(unbonded.iter().max().unwrap() - unbonded.iter().min().unwrap() >= 7, "{unbonded:?}");
    // Asked as its own move starts, it takes that move first and the grant after, and undoes neither.
    let ask = range(12, 24);
    for seed in 0..8 {
        let seen = intervals(seed, Phone { keys: Keys::Bonded, ..Phone::new(Os::Android17, 4) }, &[(200, ask)], 3_000);
        assert!(matches!(seen[..], [(321, 39), (_, 24)]), "seed {seed}: {seen:?}");
        // Granted before its own move, it keeps the grant.
        let seen = intervals(seed, Phone { keys: Keys::None, ..Phone::new(Os::Android17, 4) }, &[(200, ask)], 3_000);
        assert!(matches!(seen[..], [(_, 24)]), "seed {seed}: {seen:?}");
    }
}

/// An unbonded Android runs its link at 7.5 ms for a third of a second, then goes back to 45 ms;
/// a bonded one leaves it (`fixtures/traces/android14-*.log`).
#[test]
fn an_unbonded_android_phone_runs_fast_a_moment_and_goes_back() {
    let intervals = |seed, keys| {
        let mut f = ready(seed);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(Phone { keys, ..Phone::new(Os::Android, 4) });
        let events = run(&mut f, 4_000);
        let (up, _) = link_up(&events);
        let changes: Vec<(u64, u16)> = events
            .iter()
            .filter_map(|(t, e)| match e {
                RadioEvent::Params { result: Ok(p), .. } => Some((t.since(up).0.into(), p.interval.as_u16())),
                _ => None,
            })
            .collect();
        changes
    };
    let (mut fast, mut back) = (Vec::new(), Vec::new());
    for seed in 0..16 {
        let unbonded = intervals(seed, Keys::None);
        assert_eq!(unbonded.iter().map(|&(_, iv)| iv).collect::<Vec<_>>(), [6, 36], "{unbonded:?}");
        fast.push(unbonded[0].0);
        back.push(unbonded[1].0 - unbonded[0].0);
    }
    // Anywhere in each window, not pinned to its start.
    let spread = |v: &[u64]| v.iter().max().unwrap() - v.iter().min().unwrap();
    assert!(fast.iter().all(|t| (750..=1_000).contains(t)) && spread(&fast) >= 125, "{fast:?}");
    assert!(back.iter().all(|t| (300..=340).contains(t)) && spread(&back) >= 20, "{back:?}");
    assert_eq!(intervals(7, Keys::Bonded), []);
}

#[test]
fn a_central_start_on_a_pending_update_loses_the_phone() {
    let mut f = ready(8);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Android, 4) });
    let (up, link) = until(&mut f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None });
    // Inside the unbonded phone's own update, whenever in its window it starts.
    run(&mut f, (up + Millis(740)).0);
    f.sensor_on(Sensor::strap(1));
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    let events = run(&mut f, 12_000);
    assert!(events.iter().any(|(_, e)| *e == RadioEvent::LinkDown { link, reason: Reason::INSTANT_PASSED }));
}

/// Discovery and subscription take ATT round trips of one or two connection events each.
#[test]
fn discovery_takes_longer_on_a_slower_link() {
    let took = |units: u16| {
        let mut f = ready(9);
        let s = Sensor::strap(1);
        f.sensor_on(s);
        f.submit(Op::Connect(s.addr, conn(units))).unwrap();
        let (up, link) = until(&mut f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None });
        let id = f.submit(Op::Discover(link, DiscoverWhat::Service(s.service))).unwrap();
        let (_, service) = until(&mut f, |e| if let RadioEvent::Done(i, Ok(Outcome::Service(Some(sv)))) = e { (*i == id).then_some(*sv) } else { None });
        let id = f.submit(Op::Discover(link, DiscoverWhat::Characteristic(service, s.characteristic))).unwrap();
        let (_, ch) = until(&mut f, |e| if let RadioEvent::Done(i, Ok(Outcome::Characteristic(Some(c)))) = e { (*i == id).then_some(*c) } else { None });
        let id = f.submit(Op::Subscribe(link, ch, Cccd::Notify)).unwrap();
        let (at, ()) = until(&mut f, |e| matches!(e, RadioEvent::Done(i, _) if *i == id).then_some(()));
        at.since(up)
    };
    assert!(took(40) < Millis::secs(2), "{:?}", took(40));
    assert!(took(400) > Millis::secs(8), "{:?}", took(400));
}

/// The descriptor is the one after the characteristic the fake serves, and no other's.
#[test]
fn a_cccd_is_found_after_the_characteristic_and_only_its() {
    let mut f = ready(12);
    let s = Sensor::strap(1);
    f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let (_, link) = link_up(&run(&mut f, 2_000));
    let service = wrist_ble::ServiceRef { start: wrist_ble::AttRef(0x10), end: wrist_ble::AttRef(0x1F) };
    let look = |f: &mut Fake, value: u16| {
        let id = f.submit(Op::Discover(link, DiscoverWhat::Cccd(service, wrist_ble::CharRef { value: wrist_ble::AttRef(value), cccd: None }))).unwrap();
        until(f, |e| if let RadioEvent::Done(i, Ok(Outcome::Characteristic(c))) = e { (*i == id).then_some(*c) } else { None }).1
    };
    assert_eq!(look(&mut f, 0x12), Some(wrist_ble::CharRef { value: wrist_ble::AttRef(0x12), cccd: Some(wrist_ble::AttRef(0x13)) }));
    assert_eq!(look(&mut f, 0x15), None);
}

#[test]
fn a_service_that_appears_late_is_absent_until_it_does() {
    let mut f = ready(10);
    let s = Sensor { service_after: Millis::secs(30), ..Sensor::strap(1) };
    f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let (_, link) = link_up(&run(&mut f, 2_000));
    let id = f.submit(Op::Discover(link, DiscoverWhat::Service(s.service))).unwrap();
    assert!(run(&mut f, 5_000).iter().any(|(_, e)| *e == RadioEvent::Done(id, Ok(Outcome::Service(None)))));
    run(&mut f, 31_000);
    let id = f.submit(Op::Discover(link, DiscoverWhat::Service(s.service))).unwrap();
    assert!(run(&mut f, 40_000).iter().any(|(_, e)| matches!(e, RadioEvent::Done(i, Ok(Outcome::Service(Some(_)))) if *i == id)));
}

#[test]
fn a_sensor_that_goes_away_times_its_link_out() {
    let mut f = ready(11);
    let s = Sensor::strap(1);
    let i = f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let (_, link) = link_up(&run(&mut f, 2_000));
    f.submit(Op::Subscribe(link, CharRef { value: wrist_ble::AttRef(0x12), cccd: Some(wrist_ble::AttRef(0x13)) }, Cccd::Notify)).unwrap();
    let readings = run(&mut f, 12_000).iter().filter(|(_, e)| matches!(e, RadioEvent::Notification { .. })).count();
    assert!((9..=11).contains(&readings), "{readings}");
    let gone = f.now();
    f.sensor_off(i);
    let events = run(&mut f, 30_000);
    let down = events.iter().find(|(_, e)| matches!(e, RadioEvent::LinkDown { .. })).unwrap();
    assert_eq!(down.1, RadioEvent::LinkDown { link, reason: Reason::CONN_TIMEOUT });
    assert_eq!(down.0.since(gone), Millis::secs(4));
}

#[test]
fn what_a_lost_link_leaves_pending_is_refused_as_not_connected() {
    let mut f = ready(11);
    let s = Sensor::strap(1);
    f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let (_, link) = link_up(&run(&mut f, 2_000));
    let update = f.submit(Op::UpdateParams(link, conn(80))).unwrap();
    let hang_up = f.submit(Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)).unwrap();
    let events = run(&mut f, 30_000);
    let ended: Vec<_> = events.iter().filter_map(|(_, e)| if let RadioEvent::Done(id, r) = e { Some((*id, r.map_err(|e| e.kind))) } else { None }).collect();
    assert_eq!(ended, [(update, Err(FailureKind::NotConnected))], "{hang_up:?}");
}

#[test]
fn a_reset_takes_every_link_and_operation_with_it() {
    let mut f = ready(12);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Linux, 1));
    run(&mut f, 3_000);
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    f.reset(ResetCause::Watchdog);
    assert_eq!(run(&mut f, 60_000).iter().map(|(_, e)| *e).collect::<Vec<_>>(), [RadioEvent::ChipReset(ResetCause::Watchdog)]);
    assert!(f.submit(Op::Advertise(Some(ADV_100))).is_err());
    assert_eq!(f.phone_link(), None);
}

#[test]
fn a_bonded_phones_subscription_comes_back_from_the_bond_with_no_event() {
    let mut f = ready(13);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Android, 1));
    assert!(kinds(&run(&mut f, 3_000)).contains(&"subscribed"));
    let back = |f: &mut Fake, at: u64, phone: Phone| {
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(phone);
        let events = run(f, at + 3_000);
        (link_up(&events).1, kinds(&events).contains(&"subscribed"))
    };
    f.phone_leaves(0);
    run(&mut f, 4_000);
    let (link, wrote) = back(&mut f, 4_000, Phone::new(Os::Android, 1));
    assert!(!wrote);
    assert_eq!(f.read_console_config(link), Some(Cccd::Notify));
    f.reboot(ResetCause::PowerOn);
    run(&mut f, 17_000);
    let (link, wrote) = back(&mut f, 17_000, Phone::new(Os::Android, 1));
    assert!(!wrote, "after a restart");
    assert_eq!(f.read_console_config(link), Some(Cccd::Notify), "after a restart");
    f.phone_unsubscribes(0);
    assert_eq!(f.read_console_config(link), Some(Cccd::Off), "its own write");
    f.phone_leaves(0);
    run(&mut f, 21_000);
    let (link, _) = back(&mut f, 21_000, Phone { console: false, ..Phone::new(Os::Android, 1) });
    assert_eq!(f.read_console_config(link), Some(Cccd::Off));
}

/// A chip that has booted again gives its first link the first handle again (HARDWARE.md).
#[test]
fn a_rebooted_chip_counts_its_links_afresh() {
    let mut f = ready(12);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Linux, 1));
    let (_, first) = link_up(&run(&mut f, 3_000));
    f.reboot(ResetCause::PowerOn);
    run(&mut f, 10_000);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    assert_eq!(link_up(&run(&mut f, 13_000)).1, first);
}

/// A chip that restarts by itself drops its links at once, unreported, and says why only once it
/// has booted: up again for a plain start or a watchdog reset, but its updater takes nothing.
#[test]
fn a_reboot_drops_every_link_and_says_why_once_up() {
    for (cause, event, up) in [
        (ResetCause::PowerOn, RadioEvent::Ready(wrist_bluenrg2::INFO), true),
        (ResetCause::Watchdog, RadioEvent::ChipReset(ResetCause::Watchdog), true),
        (ResetCause::Updater, RadioEvent::ChipReset(ResetCause::Updater), false),
    ] {
        let mut f = ready(12);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        f.phone_arrives(Phone::new(Os::Linux, 1));
        run(&mut f, 3_000);
        assert!(f.phone_link().is_some());
        let at = f.now();
        f.reboot(cause);
        assert_eq!(f.phone_link(), None);
        assert!(!f.ready() && f.submit(Op::Advertise(Some(ADV_100))).is_err());
        let events = run(&mut f, 60_000);
        assert_eq!(events.iter().map(|(_, e)| *e).collect::<Vec<_>>(), [event], "{cause:?}");
        assert!(events[0].0.since(at) >= Millis(200), "{cause:?}: it boots first");
        assert_eq!(f.ready(), up, "{cause:?}");
        assert_eq!(f.advertising(), None, "{cause:?}: it comes up unconfigured");
    }
}

#[test]
fn lost_events_are_reported_and_the_snapshot_tells_the_truth() {
    let mut f = ready(13);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.lose_events(2);
    f.phone_arrives(Phone::new(Os::Linux, 1));
    let events = run(&mut f, 5_000);
    assert_eq!(kinds(&events)[..1], ["other"]);
    assert_eq!(events[0].1, RadioEvent::EventsLost(Lost::Chip));
    let snap = f.snapshot();
    assert_eq!(snap.links.iter().flatten().filter(|l| l.role == LeConnRole::Peripheral).count(), 1);
    assert!(!snap.advertising);
}

#[test]
fn every_accepted_operation_ends_by_its_deadline() {
    let mut f = ready(14);
    let s = Sensor::strap(1);
    let start = f.now();
    let id = f.submit(Op::Connect(s.addr, conn(40))).unwrap();
    let events = run(&mut f, 40_000);
    let ended = events.iter().find(|(_, e)| matches!(e, RadioEvent::Done(i, Err(_)) if *i == id)).unwrap();
    assert_eq!(ended.0.since(start), Millis::secs(30));
    assert!(f.submit(Op::Advertise(Some(ADV_995))).is_ok(), "initiating ended with its deadline");
}

#[test]
fn the_fake_is_a_radio() {
    let mut f = Fake::new(15);
    let info = now(Radio::start(&mut f, &ServerTable { services: &[] })).unwrap();
    assert_eq!(info.firmware, 2353);
    assert_eq!(f.capabilities().adv_event_len.0, 14_600);
    let id = now(Radio::submit(&mut f, Op::Advertise(Some(ADV_995)))).unwrap();
    assert_eq!(now(Radio::next(&mut f)), RadioEvent::Done(id, Ok(Outcome::Done)));
    assert!(now(Radio::snapshot(&mut f)).unwrap().advertising);
    let _ = CONSOLE;
}

fn connect_link(f: &mut Fake, s: Sensor, units: u16) -> ConnHandle {
    f.sensor_on(s);
    f.submit(Op::Connect(s.addr, conn(units))).unwrap();
    until(f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None }).1
}

/// A re-time holds the slot the scheduler gives it from when it is accepted.
#[test]
fn a_retime_holds_the_schedulers_slot() {
    let mut f = ready(16);
    connect_link(&mut f, Sensor::strap(1), 40);
    let slow = connect_link(&mut f, Sensor::strap(2), 400);
    let range = range(150, 300);
    let want: Activities = f.activities().walk(&Scheduler, &[Change::Retime { slot: 1, params: range }]).unwrap();
    f.submit(Op::UpdateParams(slow, range)).unwrap();
    assert_eq!(f.activities().central, want.central);
    let later = f.now().0 + 20_000;
    let events = run(&mut f, later);
    assert_eq!(f.activities().central, want.central);
    let applied = events.iter().find_map(|(_, e)| match e {
        RadioEvent::Params { link, result: Ok(p) } if *link == slow => Some(p.interval),
        _ => None,
    });
    assert_eq!(applied, want.central[1].map(|s| s.interval));
}

#[test]
fn advertising_is_checked_against_a_pending_retime() {
    let mut f = ready(17);
    let l = connect_link(&mut f, Sensor::strap(1), 400);
    f.submit(Op::UpdateParams(l, conn(24))).unwrap();
    let r = f.submit(Op::Advertise(Some(AdvParams { interval: wrist_ble::AdvInterval::new(792, 792).unwrap(), admits: Some(wrist_ble::Admits::Anyone) })));
    assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::Schedule(SchedKind::IntervalTooLarge), 0x85)));
}

#[test]
fn a_link_refused_as_it_forms_carries_the_schedulers_code() {
    let mut f = ready(18);
    let first = connect_link(&mut f, Sensor::strap(1), 400);
    let s = Sensor::strap(2);
    f.sensor_on(s);
    let id = f.submit(Op::Connect(s.addr, conn(200))).unwrap();
    // A slot that fills the period the attempt set.
    f.submit(Op::UpdateParams(first, ConnParams::new(40, 40, 0, 400, 76).unwrap())).unwrap();
    let (_, r) = until(&mut f, |e| if let RadioEvent::Done(i, r) = e { (*i == id).then_some(*r) } else { None });
    assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::Schedule(SchedKind::LengthFailed), 0x86)));
}

#[test]
fn nothing_is_reported_on_a_link_after_it_is_down() {
    for seed in 0..20 {
        for keys in [Keys::Bonded, Keys::PhoneLost] {
            let mut f = ready(seed);
            f.submit(Op::Advertise(Some(ADV_100))).unwrap();
            let i = f.phone_arrives(Phone { keys, ..Phone::new(Os::Android, 2) });
            let (_, link) = until(&mut f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None });
            if keys == Keys::PhoneLost {
                f.submit(Op::RequestSecurity(link)).unwrap();
                until(&mut f, |e| (*e == RadioEvent::BondLost).then_some(()));
            }
            f.phone_leaves(i);
            let later = f.now().0 + 5_000;
            let events = run(&mut f, later);
            let down = events.iter().position(|(_, e)| matches!(e, RadioEvent::LinkDown { link: l, .. } if *l == link)).unwrap();
            let after: Vec<_> = events[down + 1..]
                .iter()
                .filter(|(_, e)| match e {
                    RadioEvent::DataLength { link: l, .. } => *l == link,
                    // The one central's.
                    RadioEvent::BondLost => true,
                    RadioEvent::Pairing(p) => p.link == link,
                    _ => false,
                })
                .collect();
            assert!(after.is_empty(), "seed {seed} {keys:?}: {after:?}");
        }
    }
}

#[test]
fn a_stop_with_nothing_advertising_is_refused() {
    let mut f = ready(1);
    let r = f.submit(Op::Advertise(None));
    assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::ModeExclusion, 0x46)));
    assert_eq!(r, Err(wrist_bluenrg2::ops::refused(&Op::Advertise(None), None, BleStatus::NOT_ALLOWED)), "as the driver reads the chip's code");
}

#[test]
fn advertising_over_advertising_is_refused_and_the_old_goes_on() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    for p in [ADV_995, ADV_100] {
        let r = f.submit(Op::Advertise(Some(p)));
        assert_eq!(r.map_err(|e| (e.kind, e.native)), Err((FailureKind::ModeExclusion, 0x46)));
        assert_eq!(r, Err(wrist_bluenrg2::ops::refused(&Op::Advertise(Some(p)), None, BleStatus::NOT_ALLOWED)), "as the driver reads the chip's code");
        assert_eq!(f.advertising(), Some(ADV_100));
    }
}

/// The last parameters the link went on air with, by its start or an update.
fn last_params(events: &[(Instant, RadioEvent)], link: ConnHandle) -> LinkParams {
    events
        .iter()
        .filter_map(|(_, e)| match *e {
            RadioEvent::LinkUp { link: l, params, .. } if l == link => params,
            RadioEvent::Params { link: l, result: Ok(p) } if l == link => Some(p),
            _ => None,
        })
        .next_back()
        .expect("no parameters")
}

#[test]
fn a_phone_out_of_range_times_its_link_out() {
    let mut f = ready(13);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Linux, 1));
    let events = run(&mut f, 5_000);
    let (_, link) = link_up(&events);
    let timeout = last_params(&events, link).timeout;
    let gone = f.now();
    f.phone_vanishes(0);
    let down = run(&mut f, 60_000).into_iter().find(|(_, e)| matches!(e, RadioEvent::LinkDown { .. })).expect("it timed out");
    assert_eq!(down.1, RadioEvent::LinkDown { link, reason: Reason::CONN_TIMEOUT });
    assert_eq!(down.0.since(gone), Millis(u32::from(timeout.as_u16()) * 10));
}

#[test]
fn a_phone_that_leaves_before_it_connects_does_not_connect() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_995))).unwrap();
    let phone = f.phone_arrives(Phone::new(Os::Linux, 1));
    f.phone_leaves(phone);
    assert_eq!(kinds(&run(&mut f, 10_000)), ["done"]);
}

/// One of its two tries is still due when the watch advertises again beside the link.
#[test]
fn a_phone_that_heard_several_advertisings_connects_once() {
    for seed in 0..20 {
        let mut f = ready(seed);
        f.submit(Op::Advertise(Some(ADV_995))).unwrap();
        f.phone_arrives(Phone::new(Os::Linux, 1));
        f.submit(Op::Advertise(None)).unwrap();
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        until_up(&mut f);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        let after = run(&mut f, 10_000);
        assert!(!kinds(&after).contains(&"connected"), "seed {seed}: {after:?}");
    }
}

#[test]
fn a_sensor_switched_off_before_it_connects_does_not_connect() {
    let mut f = ready(1);
    let strap = f.sensor_on(Sensor::strap(1));
    f.submit(Op::Connect(Sensor::strap(1).addr, conn(40))).unwrap();
    f.sensor_off(strap);
    assert!(!kinds(&run(&mut f, 5_000)).contains(&"connected"));
}

#[test]
fn a_hang_up_goes_within_two_connection_events() {
    for seed in 0..8 {
        let mut f = ready(seed);
        let s = Sensor::strap(1);
        f.sensor_on(s);
        f.submit(Op::Connect(s.addr, conn(40))).unwrap();
        let (_, link) = link_up(&run(&mut f, 2_000));
        let asked = f.now();
        f.submit(Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)).unwrap();
        let down = run(&mut f, 10_000).into_iter().find(|(_, e)| matches!(e, RadioEvent::LinkDown { .. })).expect("it went down");
        assert_eq!(down.1, RadioEvent::LinkDown { link, reason: Reason::CONN_TERMINATED_BY_LOCAL_HOST }, "seed {seed}");
        assert!([Millis(50), Millis(100)].contains(&down.0.since(asked)), "seed {seed}: {:?}", down.0.since(asked));
    }
}

#[test]
fn a_comparison_refused_fails_the_pairing() {
    let mut f = ready(6);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Linux, 3) });
    let (_, link) = link_up(&run(&mut f, 3_000));
    f.submit(Op::RequestSecurity(link)).unwrap();
    run(&mut f, 4_000);
    f.submit(Op::ConfirmNumeric(link, false)).unwrap();
    let steps: Vec<_> = run(&mut f, 12_000).into_iter().filter_map(|(_, e)| if let RadioEvent::Pairing(p) = e { Some(p.step) } else { None }).collect();
    assert_eq!(steps, [PairingStep::Failed(None)]);
}

/// A notification goes to the link its operation names, and to no other central subscribed.
#[test]
fn a_notification_reaches_only_the_central_it_names() {
    let mut f = ready(1);
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    f.phone_arrives(Phone::new(Os::Android, 1));
    run(&mut f, 3_000);
    let second = f.phone_joins(Phone::new(Os::Android, 2));
    run(&mut f, 6_000);
    let [a, b] = [0, second].map(|i| f.link_of(i).expect("linked"));
    assert_eq!([a, b].map(|l| f.read_console_config(l)), [Some(Cccd::Notify); 2]);
    let notified = |f: &Fake| f.notes.iter().filter_map(|&(_, n)| if let Note::Notified(l) = n { Some(l) } else { None }).collect::<Vec<_>>();
    f.submit(Op::Notify(a, CONSOLE, wrist_ble::Payload::new(b"to one").unwrap())).unwrap();
    assert_eq!(notified(&f), [a]);
    f.phone_unsubscribes(second);
    f.submit(Op::Notify(b, CONSOLE, wrist_ble::Payload::new(b"to none").unwrap())).unwrap();
    assert_eq!(notified(&f), [a], "a central that unsubscribed");
}

/// The whitelist is the bonds as they stood when it was made: the chip refuses to make it with
/// none, or under advertising that filters by it, and such advertising answers a listed central alone.
#[test]
fn filtered_advertising_answers_only_the_bonds_the_whitelist_was_made_from() {
    let admit = Op::Bonds(wrist_ble::BondOp::Admit);
    let filtered = AdvParams { admits: Some(wrist_ble::Admits::Bonded), ..ADV_100 };
    let refused = |r: Result<wrist_ble::OpId, wrist_ble::Failure>| r.err().map(|f| f.native);
    let disallowed = Some(u16::from(BleStatus::COMMAND_DISALLOWED.into_inner()));
    let mut f = ready(1);
    assert_eq!(refused(f.submit(admit)), disallowed, "no bond to list");
    f.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Linux, 2) });
    assert_eq!(refused(f.submit(admit)), disallowed, "a central with no bond is none");
    f.submit(Op::Advertise(Some(filtered))).unwrap();
    f.phone_arrives(Phone::new(Os::Android, 1));
    run(&mut f, 20_000);
    assert_eq!(f.phone_links().count(), 0, "neither is listed");
    assert_eq!(refused(f.submit(admit)), disallowed, "advertising filters by the list");
    f.submit(Op::Advertise(None)).unwrap();
    f.submit(admit).unwrap();
    f.submit(Op::Advertise(Some(filtered))).unwrap();
    let events = run(&mut f, 40_000);
    assert_eq!(f.phone_links().count(), 1, "{:?}", kinds(&events));
    // Unfiltered advertising is no bar to making it.
    let mut f = ready(1);
    f.phone_arrives(Phone::new(Os::Android, 1));
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    assert!(f.submit(admit).is_ok());
}

/// A link does not count as the radio busy.
#[test]
fn private_addresses_are_set_with_the_radio_idle() {
    let resolve = Op::Bonds(wrist_ble::BondOp::Resolve);
    for busy in [Op::Advertise(Some(ADV_100)), Op::Scan(Some(SCAN_30)), Op::Connect(Sensor::strap(1).addr, conn(40))] {
        let mut f = ready(1);
        f.submit(busy).unwrap();
        assert_eq!(f.submit(resolve).map_err(|e| e.native), Err(u16::from(BleStatus::COMMAND_DISALLOWED.into_inner())), "{busy:?}");
    }
    // A scan stopped is still the radio's until its end.
    let mut f = ready(1);
    f.submit(Op::Scan(Some(SCAN_30))).unwrap();
    f.submit(Op::Scan(None)).unwrap();
    assert!(f.submit(resolve).is_err());
    until(&mut f, |e| (*e == RadioEvent::ScanDone).then_some(()));
    assert!(f.submit(resolve).is_ok());
    let mut f = ready(1);
    f.phone_arrives(Phone::new(Os::Android, 1));
    f.submit(Op::Advertise(Some(ADV_100))).unwrap();
    run(&mut f, 20_000);
    assert_eq!((f.phone_links().count(), f.advertising()), (1, None));
    assert!(f.submit(resolve).is_ok());
}

/// A snapshot has the address its link came from.
#[test]
fn a_private_central_links_from_a_new_address_each_time() {
    let mut f = ready(1);
    let mut from = |phone: Phone| {
        let i = f.phone_arrives(phone);
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        let at = until(&mut f, |e| if let RadioEvent::LinkUp { peer, .. } = e { Some(*peer) } else { None }).1;
        assert_eq!(f.snapshot().links.iter().flatten().map(|l| l.peer).collect::<Vec<_>>(), [at]);
        f.phone_leaves(i);
        until(&mut f, |e| matches!(e, RadioEvent::LinkDown { .. }).then_some(()));
        at
    };
    let (own, private) = (Phone::new(Os::Android, 1), Phone { private: true, ..Phone::new(Os::Android17, 2) });
    let seen = [from(private), from(private), private.addr];
    assert!(seen[0] != seen[1] && !seen[..2].contains(&seen[2]), "{seen:?}");
    assert_eq!(from(own), own.addr);
}

/// The phone pairs again; one whose pairing completed comes back with its keys.
#[test]
fn a_pairing_cut_short_keeps_no_bond() {
    for complete in [false, true] {
        let mut f = ready(6);
        // The next link asked for security: whether the phone pairs, or encrypts with its keys.
        let secured = |f: &mut Fake| {
            f.submit(Op::Advertise(Some(ADV_100))).unwrap();
            let link = until(f, |e| if let RadioEvent::LinkUp { link, .. } = e { Some(*link) } else { None }).1;
            f.submit(Op::RequestSecurity(link)).unwrap();
            let pairs = until(f, |e| match e {
                RadioEvent::Pairing(wrist_ble::PairingEvent { step: PairingStep::Numeric(_), .. }) => Some(true),
                RadioEvent::Encryption { .. } => Some(false),
                _ => None,
            });
            (link, pairs.1)
        };
        let hang_up = |f: &mut Fake, link| {
            f.submit(Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)).unwrap();
            until(f, |e| matches!(e, RadioEvent::LinkDown { .. }).then_some(()));
        };
        f.phone_arrives(Phone { keys: Keys::None, ..Phone::new(Os::Linux, 3) });
        let (link, pairs) = secured(&mut f);
        assert!(pairs);
        f.submit(Op::ConfirmNumeric(link, true)).unwrap();
        until(&mut f, |e| matches!(e, RadioEvent::Encryption { .. }).then_some(()));
        assert_eq!(f.bonds(), 0, "not before the pairing completes");
        if complete {
            until(&mut f, |e| matches!(e, RadioEvent::Pairing(p) if p.step == PairingStep::Complete).then_some(()));
        }
        hang_up(&mut f, link);
        assert_eq!(f.bonds(), u8::from(complete));
        assert_eq!(secured(&mut f).1, !complete);
    }
    // A phone whose bond the chip lost still has its own keys, and fails with them each time.
    let mut f = ready(6);
    f.phone_arrives(Phone { keys: Keys::ChipLost, ..Phone::new(Os::Linux, 3) });
    for _ in 0..2 {
        f.submit(Op::Advertise(Some(ADV_100))).unwrap();
        let link = until(&mut f, |e| if let RadioEvent::Encryption { link, on: Err(_) } = e { Some(*link) } else { None }).1;
        f.submit(Op::Disconnect(link, wrist_ble::DisconnectReason::RemoteUserTerminatedConn)).unwrap();
        until(&mut f, |e| matches!(e, RadioEvent::LinkDown { .. }).then_some(()));
    }
}

/// A link out whose answer is lost is refused as unanswered, and the chip goes on initiating past
/// the deadline that ends one the driver knows of.
#[test]
fn an_initiation_whose_answer_is_lost_runs_on_unheard() {
    let connect = Op::Connect(Sensor::strap(1).addr, conn(40));
    for lost in [false, true] {
        let mut f = ready(1);
        f.lose_answers(usize::from(lost));
        assert_eq!(f.submit(connect).is_err(), lost);
        let events = run(&mut f, 60_000);
        assert_eq!(f.activities().initiating.is_some(), lost);
        assert_eq!(events.is_empty(), lost, "{events:?}");
    }
}
