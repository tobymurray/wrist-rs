//! A second central beside the first and the lock on new ones, against the fake chip, every step
//! checked.

use wrist_ble::policy::engine::Input;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_ble::policy::pairing::PAIRING_WINDOW;
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::status::{Admission, PhoneStatus};
use wrist_ble::{Admits, Millis, ResetCause};
use wrist_ble_sim::peers::{Keys, Os, Phone};
use wrist_ble_sim::sim::{on, Sim};

/// Up on the cable, a second phone wanted beside the first.
fn started(seed: u64) -> Sim {
    let g = on(Power::Cable);
    Sim::started(seed, Goals { phone: PhoneGoal { beside: true, ..g.phone }, ..g })
}

fn admits(s: &Sim) -> Option<Admits> {
    s.fake.advertising().and_then(|a| a.admits)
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
/// window lets one in, its pairing closes the window, and it comes back afterwards as a bonded one.
#[test]
fn advertising_resumes_with_one_phone_up_and_stops_at_two() {
    for seed in 0..10 {
        let mut s = bonded(seed);
        assert_eq!((admits(&s), s.status().pairing), (Some(Admits::Bonded), Admission::Locked), "seed {seed}: {}", s.line());
        assert!(s.line().starts_with("[ble] status phone=connected ") && s.line().ends_with(" pairing=locked"), "seed {seed}: {}", s.line());
        let second = s.fake.phone_arrives(stranger(Os::Linux, 2));
        s.run_for(Millis::secs(30));
        assert_eq!(links(&s), 1, "seed {seed}: a central with no bond connected to a locked watch\n{}", s.report());
        s.input(Input::Pairing(true));
        s.run_for(Millis::secs(5));
        assert_eq!((links(&s), admits(&s)), (2, None), "seed {seed}: the second is linked, and nothing advertises for a third\n{}", s.report());
        pair(&mut s, seed);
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
        assert_eq!((links(&s), admits(&s)), (0, Some(Admits::Bonded)), "seed {seed}: {}", s.line());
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
        assert_eq!((admits(&s), s.status().pairing), (Some(Admits::Bonded), Admission::Locked), "seed {seed}: {}", s.line());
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
