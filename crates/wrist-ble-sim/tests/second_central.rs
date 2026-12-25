//! A second central beside the first and the lock on new ones, against the fake chip, every step
//! checked.

use wrist_ble::bt_hci::param::PrivacyMode;
use wrist_ble::policy::engine::Input;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, ScanGoal, Want};
use wrist_ble::policy::pairing::PAIRING_WINDOW;
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::policy::status::{Admission, PhoneStatus};
use wrist_ble::{Admits, Millis, ResetCause, ScanDuty};
use wrist_ble_sim::peers::{Keys, Os, Phone, Sensor};
use wrist_ble_sim::sim::{on, Sim};

/// Up on the cable, a second phone wanted beside the first.
fn started(seed: u64) -> Sim {
    let g = on(Power::Cable);
    Sim::started(seed, Goals { phone: PhoneGoal { beside: true, ..g.phone }, ..g })
}

fn admits(s: &Sim) -> Option<Admits> {
    s.fake.advertising().and_then(|a| a.admits)
}

/// Whether advertising takes bonded centrals alone, all of them or in turn the one that left last.
fn bonded_only(s: &Sim) -> bool {
    s.fake.advertising().is_some_and(|a| a.bonded_only())
}

fn links(s: &Sim) -> usize {
    s.fake.phone_links().count()
}

fn stranger(os: Os, n: u8) -> Phone {
    Phone { keys: Keys::None, ..Phone::new(os, n) }
}

/// The phone that has just connected with no bond pairs, the wearer saying its digits match.
fn pair(s: &mut Sim, seed: u64) {
    s.run_for(Millis::secs(8));
    let Some(Ask::Compare(value)) = s.core.state.phones.ask() else { panic!("seed {seed}: no comparison asked: {}\n{}", s.line(), s.report()) };
    s.input(Input::Answer(value, true));
    s.run_for(Millis::secs(10));
}

/// A watch with the phone at index 0 bonded and linked, so locked.
fn bonded(seed: u64) -> Sim {
    let mut s = started(seed);
    assert_eq!((admits(&s), s.status().pairing), (Some(Admits::Anyone), Admission::Open { left: None }), "seed {seed}: no bond, so open");
    s.fake.phone_arrives(stranger(Os::Android, 1));
    s.run_for(Millis::secs(5));
    pair(&mut s, seed);
    assert_eq!(s.status().phone, PhoneStatus::Connected, "seed {seed}: {}", s.line());
    s
}

/// Locked, as a watch with a bond rests, a central with none cannot connect to it; the wearer's
/// window lets the linked one go and a new one in, whose pairing closes the window, and both are
/// then linked as bonded ones.
#[test]
fn advertising_resumes_with_one_phone_up_and_stops_at_two() {
    for seed in 0..10 {
        let mut s = bonded(seed);
        assert_eq!((admits(&s), s.status().pairing), (Some(Admits::Bonded), Admission::Locked), "seed {seed}: {}", s.line());
        assert!(s.line().starts_with("[ble] status phone=connected ") && s.line().ends_with(" pairing=locked"), "seed {seed}: {}", s.line());
        let second = s.fake.phone_arrives(stranger(Os::Linux, 2));
        s.run_for(Millis::secs(30));
        assert_eq!(links(&s), 1, "seed {seed}: a central with no bond connected to a locked watch\n{}", s.report());
        s.fake.phone_leaves(second);
        s.input(Input::Pairing(true));
        s.run_for(Millis::secs(1));
        s.fake.phone_arrives(stranger(Os::Linux, 2));
        pair_racing(&mut s, seed);
        s.run_for(Millis::secs(30));
        assert_eq!(s.status().links, [Some(PhoneStatus::Connected); 2], "seed {seed}: {}", s.line());
        assert_eq!(s.status().pairing, Admission::Locked, "seed {seed}: its bond closed the window");
        s.fake.phone_leaves(second);
        s.run_for(Millis::secs(5));
        assert_eq!((links(&s), admits(&s)), (1, Some(Admits::Bonded)), "seed {seed}: {}", s.line());
        s.fake.phone_arrives(Phone::new(Os::Linux, 2));
        s.run_for(Millis::secs(10));
        assert_eq!(s.status().links, [Some(PhoneStatus::Connected); 2], "seed {seed}: bonded, it connects to the locked watch\n{}", s.report());
        s.fake.phone_leaves(0);
        s.fake.phone_leaves(second);
        s.run_for(Millis::secs(5));
        assert_eq!((links(&s), bonded_only(&s)), (0, true), "seed {seed}: {}", s.line());
    }
}

/// The new phone pairs before the window closes, though the bonded one comes back each time it is
/// let go.
fn pair_racing(s: &mut Sim, seed: u64) {
    for _ in 0..PAIRING_WINDOW.0 / 1_000 {
        s.run_for(Millis::secs(1));
        if let Some(Ask::Compare(value)) = s.core.state.phones.ask() {
            assert_eq!((links(s), admits(s)), (1, None), "seed {seed}: {}", s.line());
            s.input(Input::Answer(value, true));
            return s.run_for(Millis::secs(10));
        }
    }
    panic!("seed {seed}: kept out for the whole window\n{}", s.report());
}

/// A strap's link is not a phone's: the window leaves it.
#[test]
fn a_window_keeps_the_strap() {
    for seed in 0..10 {
        let mut s = bonded(seed);
        let strap = Sensor::strap(7);
        s.fake.sensor_on(strap);
        let want = Want { profile: &HEART_RATE, peer: strap.addr, priority: 0 };
        s.goals(Goals { peripherals: [Some(want), None, None], ..*s.core.goals() });
        s.run_for(Millis::mins(1));
        let central = |s: &Sim| s.core.state.centrals.links.iter().flatten().map(|l| l.link).collect::<Vec<_>>();
        let held = central(&s);
        assert_eq!(held.len(), 1, "seed {seed}: {}", s.line());
        s.fake.phone_arrives(stranger(Os::Linux, 2));
        s.input(Input::Pairing(true));
        pair_racing(&mut s, seed);
        assert_eq!((central(&s), s.status().pairing), (held, Admission::Locked), "seed {seed}: {}", s.line());
    }
}

/// A window nobody comes to closes itself, and the watch is locked again.
#[test]
fn the_window_closes_itself() {
    for seed in 0..10 {
        let mut s = bonded(seed);
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(5));
        s.input(Input::Pairing(true));
        s.run_for(Millis::secs(5));
        assert_eq!(admits(&s), Some(Admits::Anyone), "seed {seed}: {}", s.line());
        s.run_for(PAIRING_WINDOW);
        assert_eq!((bonded_only(&s), s.status().pairing), (true, Admission::Locked), "seed {seed}: {}", s.line());
        s.fake.phone_arrives(stranger(Os::Mac, 3));
        s.run_for(Millis::secs(30));
        assert_eq!(links(&s), 0, "seed {seed}: {}", s.line());
    }
}

/// The whitelist follows the bonds: a central bonded since it was made connects, one the watch
/// has since forgotten no longer does, and forgetting the last opens the watch.
#[test]
fn a_forgotten_central_no_longer_connects() {
    // The chip no longer has its keys, as after `ble forget`.
    let forgotten = |os, n| Phone { keys: Keys::ChipLost, ..Phone::new(os, n) };
    for seed in 0..10 {
        let mut s = bonded(seed);
        let other = s.fake.phone_arrives(Phone::new(Os::Linux, 2));
        s.run_for(Millis::secs(10));
        assert_eq!(links(&s), 2, "seed {seed}: a central bonded since the list was made is not in it\n{}", s.report());
        s.fake.phone_leaves(0);
        s.fake.phone_leaves(other);
        s.run_for(Millis::secs(5));
        s.fake.phone_arrives(forgotten(Os::Linux, 2));
        s.run_for(Millis::secs(30));
        assert_eq!((links(&s), admits(&s)), (0, Some(Admits::Bonded)), "seed {seed}: the forgotten central connected\n{}", s.report());
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
        s.run_for(Millis::secs(10));
        assert_eq!(links(&s), 1, "seed {seed}: the bonded central did not\n{}", s.report());
        s.fake.phone_leaves(0);
        s.run_for(Millis::secs(5));
        s.fake.phone_arrives(forgotten(Os::Android, 1));
        s.run_for(Millis::secs(10));
        assert_eq!(s.status().pairing, Admission::Open { left: None }, "seed {seed}: {}", s.line());
        assert!(links(&s) > 0, "seed {seed}: with no bond left any central is taken\n{}", s.report());
    }
}

/// A chip that restarts by itself comes back locked, its whitelist made again: the bonded central
/// returns, and one with no bond is still kept out.
#[test]
fn a_restart_keeps_the_lock() {
    for seed in 0..10 {
        let mut s = bonded(seed);
        s.fake.reboot(ResetCause::Watchdog);
        s.run_for(Millis::mins(1));
        assert_eq!((links(&s), admits(&s)), (1, Some(Admits::Bonded)), "seed {seed}: the bonded central is refused after the restart\n{}", s.report());
        s.fake.phone_arrives(stranger(Os::Mac, 3));
        s.run_for(Millis::secs(30));
        assert_eq!((links(&s), admits(&s)), (1, Some(Admits::Bonded)), "seed {seed}: {}", s.line());
    }
}

fn private(os: Os, n: u8) -> Phone {
    Phone { private: true, ..Phone::new(os, n) }
}

/// Locked, with two bonded centrals away: the first uses its identity address, the second private
/// ones.
fn both_away(seed: u64, set: impl Fn(&mut Sim)) -> Sim {
    let mut s = bonded(seed);
    set(&mut s);
    s.input(Input::Pairing(true));
    s.run_for(Millis::secs(5));
    let second = s.fake.phone_arrives(Phone { keys: Keys::None, ..private(Os::Android17, 2) });
    s.run_for(Millis::secs(5));
    pair(&mut s, seed);
    s.fake.phone_leaves(0);
    s.fake.phone_leaves(second);
    s.run_for(Millis::secs(5));
    assert_eq!((links(&s), bonded_only(&s), s.status().pairing), (0, true, Admission::Locked), "seed {seed}: {}", s.line());
    s
}

/// Whether `phone` connects within half a minute, gone again afterwards.
fn connects(s: &mut Sim, phone: Phone) -> bool {
    let i = s.fake.phone_arrives(phone);
    s.run_for(Millis::secs(30));
    let up = links(s) == 1;
    s.fake.phone_leaves(i);
    s.run_for(Millis::secs(5));
    up
}

/// Again after the chip restarts, and never one with no bond.
#[test]
fn a_locked_watch_takes_bonded_centrals_from_either_address() {
    for seed in 0..10 {
        let mut s = both_away(seed, |_| {});
        for _ in 0..2 {
            assert!(connects(&mut s, private(Os::Android17, 2)), "seed {seed}: refused from a private address\n{}", s.report());
            assert!(connects(&mut s, Phone::new(Os::Android, 1)), "seed {seed}: refused from its identity address\n{}", s.report());
            assert!(!connects(&mut s, Phone { keys: Keys::None, ..private(Os::Mac, 3) }), "seed {seed}: a stranger connected\n{}", s.report());
            s.fake.reboot(ResetCause::Watchdog);
            s.run_for(Millis::mins(1));
        }
    }
}

/// A bonded central that forgets the watch and pairs again with a new identity key keeps its
/// address among the bonds, and the locked watch takes it from the addresses its new key makes.
#[test]
fn a_locked_watch_takes_a_central_that_paired_again_with_a_new_key() {
    for seed in 0..10 {
        let mut s = both_away(seed, |_| {});
        let anew = Phone { irk: 1, ..private(Os::Android17, 2) };
        assert!(!connects(&mut s, Phone { keys: Keys::None, ..anew }), "seed {seed}: a key the chip was never given\n{}", s.report());
        s.input(Input::Pairing(true));
        let i = s.fake.phone_arrives(Phone { keys: Keys::None, ..anew });
        s.run_for(Millis::secs(5));
        let bonds: Vec<_> = s.fake.bonded().collect();
        pair(&mut s, seed);
        s.fake.phone_leaves(i);
        s.run_for(Millis::secs(5));
        assert_eq!((links(&s), s.status().pairing, s.fake.bonded().collect::<Vec<_>>()), (0, Admission::Locked, bonds), "seed {seed}: {}", s.line());
        assert!(connects(&mut s, anew), "seed {seed}: refused from its new key's address\n{}", s.report());
        assert!(connects(&mut s, Phone::new(Os::Android, 1)), "seed {seed}: the other central\n{}", s.report());
    }
}

/// The chip still scans when it is first asked, just after the scan's stop.
#[test]
fn a_central_that_pairs_during_a_scan_is_taken_from_a_private_address() {
    for seed in 0..10 {
        let mut s = both_away(seed, |_| {});
        let g = *s.core.goals();
        s.input(Input::Pairing(true));
        let third = s.fake.phone_arrives(Phone { keys: Keys::None, ..private(Os::Linux, 3) });
        s.run_for(Millis::secs(13));
        let Some(Ask::Compare(value)) = s.core.state.phones.ask() else { panic!("seed {seed}: {}", s.report()) };
        s.input(Input::Answer(value, true));
        s.goals(Goals { scan: Some(ScanGoal { duration: Millis::secs(10), duty: ScanDuty::new(160, 96).unwrap() }), ..g });
        s.run_for(Millis::secs(8));
        assert!(s.fake.bonds() == 3 && s.fake.activities().scanning.is_some(), "seed {seed}: {}", s.report());
        s.fake.phone_leaves(third);
        s.goals(g);
        s.run_for(Millis::secs(5));
        assert!(connects(&mut s, private(Os::Linux, 3)), "seed {seed}: {}", s.report());
    }
}

/// The mode a central is in once listed, unless told otherwise (Core Vol 4 Part E §7.8.38).
#[test]
fn network_privacy_mode_shuts_out_identity_addresses() {
    for seed in 0..10 {
        let mut s = both_away(seed, |s| s.fake.privacy = PrivacyMode::Network);
        assert!(connects(&mut s, private(Os::Android17, 2)), "seed {seed}: {}", s.report());
        assert!(!connects(&mut s, Phone::new(Os::Android, 1)), "seed {seed}: {}", s.report());
    }
}

/// A chip that will not resolve private addresses still takes bonded centrals from their identity
/// addresses, and is not restarted.
#[test]
fn a_chip_that_resolves_nothing_takes_identity_addresses() {
    for seed in 0..10 {
        let mut s = both_away(seed, |s| s.fake.resolve_refused = true);
        let resets = s.core.counters.resets;
        assert!(!connects(&mut s, private(Os::Android17, 2)), "seed {seed}: {}", s.report());
        assert!(connects(&mut s, Phone::new(Os::Android, 1)), "seed {seed}: {}", s.report());
        assert_eq!(s.core.counters.resets, resets, "seed {seed}");
    }
}
