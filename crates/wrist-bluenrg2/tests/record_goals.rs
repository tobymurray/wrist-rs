//! A chosen PM5 is preserved by the flight recorder, beside a heart-rate strap.

use wrist_ble::policy::goals::{Goals, Want};
use wrist_ble::policy::profile::{Kind, CONCEPT2, HEART_RATE};
use wrist_ble::{AddrKind, BdAddr, PeerAddr};
use wrist_bluenrg2::shadow::record::{decode_goals, encode_goals, GOALS_MAX};

#[test]
fn a_pm5_and_strap_replay_in_their_original_slots() {
    let peer = PeerAddr {
        kind: AddrKind::RANDOM,
        addr: BdAddr::new([1, 2, 3, 4, 5, 0xC0]),
    };
    let mut goals = Goals::OFF;
    goals.radio_on = true;
    goals.peripherals[0] = Some(Want { profile: &HEART_RATE, peer, priority: 0 });
    goals.peripherals[1] = Some(Want { profile: &CONCEPT2, peer, priority: 1 });
    let mut b = [0; GOALS_MAX];
    let len = encode_goals(&goals, &mut b);
    let replayed = decode_goals(&b[..len]).unwrap();
    assert_eq!(replayed.peripherals[0].unwrap().profile.kind, Kind::HeartRate);
    let rower = replayed.peripherals[1].unwrap();
    assert_eq!((rower.profile.kind, rower.peer, rower.priority), (Kind::Concept2, peer, 1));
    assert!(replayed.peripherals[2].is_none());
}
