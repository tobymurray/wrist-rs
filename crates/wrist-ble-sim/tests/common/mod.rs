#![allow(dead_code)]

use wrist_ble::{AddrKind, AdvParams, BdAddr, BluetoothUuid, Capabilities, ChipInfo, ConnHandle, CoreSpecificationVersion, Duration, Instant, Millis, PeerAddr};
use wrist_ble::policy::chip::{self, ChipMachine};
use wrist_ble::policy::goals::{Power, Want};
use wrist_ble::policy::peripheral::{Ctx, Event, Peripheral};
use wrist_ble::policy::phone::{self, Phone};
use wrist_ble::policy::plan::Verdict;
use wrist_ble::policy::profile::{Cadence, Contact, Kind, Profile, Reading, SecurityNeed, Silence};
use wrist_ble::policy::status::{status, PeerState};
use wrist_ble::policy::{Peer, State};

fn no_parse(_: &[u8]) -> Option<Reading> {
    None
}

pub static HR: Profile = Profile {
    kind: Kind::HeartRate,
    service: BluetoothUuid::from_u16(0x180D),
    subscribe: &[BluetoothUuid::from_u16(0x2A37)],
    security: SecurityNeed::None,
    cadence: Cadence::Every(Millis::secs(1)),
    silence: Silence::Fault,
    unit: "bpm",
    quiet: Millis::secs(5),
    stale: Millis::secs(30),
    parse: no_parse,
};

pub static CSC: Profile = Profile {
    kind: Kind::Csc,
    service: BluetoothUuid::from_u16(0x1816),
    subscribe: &[BluetoothUuid::from_u16(0x2A5B)],
    security: SecurityNeed::None,
    cadence: Cadence::Events,
    silence: Silence::Idle,
    unit: "rpm",
    quiet: Millis::secs(5),
    stale: Millis::secs(30),
    parse: no_parse,
};

pub fn peer() -> PeerAddr {
    PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([1, 2, 3, 4, 5, 6]) }
}

pub fn phone() -> ConnHandle {
    ConnHandle::new(0)
}

pub fn sensor() -> ConnHandle {
    ConnHandle::new(1)
}
pub const INFO: ChipInfo = ChipInfo {
    hci_version: CoreSpecificationVersion::VERSION_5_2,
    lmp_version: CoreSpecificationVersion::VERSION_5_2,
    manufacturer: 0x30,
    firmware: 2353,
};

/// About once a second, in 0.625 ms units.
pub const ADV_995: AdvParams = AdvParams { interval_min: Duration::from_u16(1592), interval_max: Duration::from_u16(1592), connectable: true };

pub const fn t(ms: u64) -> Instant {
    Instant(ms)
}

pub fn secs(s: u64) -> Instant {
    Instant(s * 1_000)
}

pub fn ctx(profile: &'static Profile) -> Ctx<'static> {
    Ctx { profile, peer: peer(), power: Power::Battery, workout: false, radio: true }
}

pub fn bpm(value: u16) -> Event {
    Event::Reading(Reading { value, contact: Contact::Detected })
}

/// Chosen at `at` and subscribed by the same instant.
pub fn live(ctx: &Ctx<'_>, at: Instant) -> Peripheral {
    [Event::Want, Event::LinkUp(sensor()), Event::Discovered(true), Event::Subscribed(true)]
        .into_iter()
        .fold(Peripheral::default(), |p, e| p.step(ctx, at, e))
}

/// Ticks at every deadline up to `to`, failing if the machine stops making progress.
/// `p` stepped at each of its deadlines until `to`, each attempt taken by the chip as soon as it
/// is sought.
pub fn run(mut p: Peripheral, ctx: &Ctx<'_>, from: Instant, to: Instant) -> Peripheral {
    let mut now = from;
    p = attempt(p, ctx, now);
    while let Some(due) = p.deadline(ctx, now) {
        if due > to {
            break;
        }
        let next = attempt(p.step(ctx, due.max(now), Event::Tick), ctx, due.max(now));
        assert!(due > now || next != p, "stuck at {now:?} with {p:?}");
        now = due.max(now);
        p = next;
    }
    p
}

/// `p`'s attempt taken by the chip, if it has just been sought.
pub fn attempt(p: Peripheral, ctx: &Ctx<'_>, now: Instant) -> Peripheral {
    match p.stage {
        wrist_ble::policy::peripheral::Stage::Seeking { since, .. } if since == now => p.step(ctx, now, Event::Attempting),
        _ => p,
    }
}

pub const CAPS: &Capabilities = &wrist_bluenrg2::CAPABILITIES;

pub fn ready_chip(at: Instant) -> ChipMachine {
    let (c, _) = ChipMachine::OFF.step(CAPS, at, chip::Event::RadioOn);
    c.step(CAPS, at, chip::Event::Ready(INFO)).0
}

/// The chip ready and the phone discoverable, nothing advertising yet.
pub fn ready(at: Instant) -> State {
    State {
        chip: ready_chip(at),
        phone: Phone::Off.step(at, phone::Event::RadioOn).0,
        phone_verdict: Verdict::Fits,
        silent_since: at,
        ..State::OFF
    }
}

pub fn phone_up(state: &mut State, at: Instant) {
    state.phone = state.phone.step(at, phone::Event::LinkUp(phone(), peer())).0;
}

pub fn with_peer(mut state: State, profile: &'static Profile, machine: Peripheral) -> State {
    state.peers[0] = Some(Peer { want: Want { profile, peer: peer(), priority: 0 }, machine });
    state
}

pub fn line(state: &State, now: Instant) -> String {
    let mut s = String::new();
    status(state, now).write_line(&mut s).unwrap();
    s
}

pub fn peer_state(state: &State, now: Instant) -> PeerState {
    status(state, now).peers[0].unwrap().state
}
