//! Seeded runs over random phones, power, resets and restarts, lost events and refusals, every step
//! checked.

use proptest::prelude::*;
use wrist_ble::{Admits, Change, Millis, Op, ResetCause, SchedKind};
use wrist_ble::policy::chip::{Chip, FaultCause};
use wrist_ble::policy::engine::Input;
use wrist_ble::policy::goals::{Goals, Power, Want};
use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble_sim::fake::Note;
use wrist_ble_sim::peers::{Keys, Os, Phone, Sensor};
use wrist_ble_sim::sim::{on, Sim};

#[derive(Clone, Copy, Debug)]
enum Act {
    Arrive(Os, Keys),
    /// A second phone connects at once beside a link that is up.
    Join(Os, Keys),
    Leave,
    LeaveOther,
    Vanish,
    Power(Power),
    Transfer(bool),
    Discoverable(bool),
    Radio(bool),
    /// The wearer opens pairing, or closes it.
    Pairing(bool),
    Reset,
    /// The chip restarts by itself and comes back up unasked, the updater among the reasons.
    Reboot(ResetCause),
    LoseEvents(usize),
    Unknown,
    Answer(bool),
    /// The chip refuses advertising at this many 0.625 ms units, though the model admits it.
    Diverge(u16),
}

fn act() -> impl Strategy<Value = Act> {
    let os = prop_oneof![Just(Os::Mac), Just(Os::Android), Just(Os::Android17), Just(Os::Linux)];
    let keys = prop_oneof![4 => Just(Keys::Bonded), 1 => Just(Keys::None), 1 => Just(Keys::PhoneLost), 1 => Just(Keys::ChipLost)];
    let power = prop_oneof![Just(Power::Cable), Just(Power::Battery)];
    let cause = prop_oneof![Just(ResetCause::PowerOn), Just(ResetCause::Watchdog), Just(ResetCause::Brownout), Just(ResetCause::Updater)];
    prop_oneof![
        6 => (os.clone(), keys.clone()).prop_map(|(o, k)| Act::Arrive(o, k)),
        3 => (os, keys).prop_map(|(o, k)| Act::Join(o, k)),
        4 => Just(Act::Leave),
        2 => Just(Act::LeaveOther),
        1 => Just(Act::Vanish),
        4 => power.prop_map(Act::Power),
        1 => any::<bool>().prop_map(Act::Transfer),
        1 => any::<bool>().prop_map(Act::Discoverable),
        1 => any::<bool>().prop_map(Act::Radio),
        2 => any::<bool>().prop_map(Act::Pairing),
        1 => Just(Act::Reset),
        1 => cause.prop_map(Act::Reboot),
        1 => (1..4usize).prop_map(Act::LoseEvents),
        1 => Just(Act::Unknown),
        2 => any::<bool>().prop_map(Act::Answer),
        1 => prop_oneof![Just(160u16), Just(792), Just(1592), Just(3992)].prop_map(Act::Diverge),
    ]
}

fn play(seed: u64, script: &[(u32, Act)]) {
    let mut s = Sim::started(seed, on(Power::Battery));
    run(&mut s, script);
    s.run_for(Millis::mins(2));
}

fn run(s: &mut Sim, script: &[(u32, Act)]) {
    let mut unknown = 0;
    for &(wait, a) in script {
        s.run_for(Millis(wait));
        let g = *s.core.goals();
        match a {
            Act::Arrive(os, keys) => {
                s.fake.phone_arrives(Phone { keys, ..Phone::new(os, 1) });
            }
            Act::Join(os, keys) => {
                s.fake.phone_joins(Phone { keys, ..Phone::new(os, 2) });
            }
            Act::Leave => s.fake.phone_leaves(0),
            Act::LeaveOther => s.fake.phone_leaves(1),
            Act::Vanish => s.fake.phone_vanishes(0),
            Act::Power(p) => s.power(p),
            Act::Transfer(t) => s.timing(g.power, t),
            Act::Discoverable(d) => s.goals(Goals { phone: wrist_ble::policy::goals::PhoneGoal { discoverable: d, ..g.phone }, ..g }),
            Act::Radio(r) => s.goals(Goals { radio_on: r, ..g }),
            Act::Pairing(open) => s.input(Input::Pairing(open)),
            Act::Reset => s.fake.reset(ResetCause::Crash),
            Act::Reboot(cause) => s.fake.reboot(cause),
            Act::LoseEvents(n) => s.fake.lose_events(n),
            Act::Unknown => {
                s.fake.unknown(0x0C99);
                unknown += 1;
            }
            Act::Answer(yes) => {
                if let Some(Ask::Compare(value)) = s.core.state.phones.ask() {
                    s.input(Input::Answer(value, yes));
                }
            }
            Act::Diverge(units) => s.fake.diverge(Box::new(move |_, c| match c {
                Change::Advertise(Some(p)) if p.interval.min().as_u16() == units => Some(SchedKind::LengthFailed),
                _ => None,
            })),
        }
    }
    if s.fake.ready() {
        assert!(s.core.counters.unknown_events <= unknown);
    }
}

/// Whatever came before, a chip that restarts by itself under a phone's link, once in the hour, is
/// brought up again: advertising or linked, and not given up on as one that kept resetting.
fn restart_under_a_link(seed: u64, script: &[(u32, Act)], cause: ResetCause) {
    let mut s = Sim::started(seed, on(Power::Battery));
    let calm: Vec<(u32, Act)> = script.iter().copied().filter(|(_, a)| !matches!(a, Act::Reset | Act::Reboot(_) | Act::Radio(_) | Act::Diverge(_))).collect();
    run(&mut s, &calm);
    s.goals(on(Power::Battery));
    s.input(Input::Pairing(false));
    s.fake.phone_leaves(0);
    s.run_for(Millis::secs(10));
    s.fake.phone_arrives(Phone::new(Os::Android, 2));
    s.run_for(Millis::secs(30));
    assert!(s.fake.phone_link().is_some(), "seed {seed}: no link to restart under: {}", s.line());
    let resets = s.core.counters.resets;
    s.fake.reboot(cause);
    s.run_for(Millis::mins(2));
    assert!(s.fake.advertising().is_some() || s.fake.phone_link().is_some(), "seed {seed} {cause:?}: silent: {}", s.line());
    assert!(!matches!(s.core.state.chip.state, Chip::Fault { cause: FaultCause::KeptResetting, .. }), "seed {seed} {cause:?}: {}", s.line());
    assert!(s.core.counters.resets > resets, "seed {seed} {cause:?}: the restart went uncounted");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn the_invariants_hold_whatever_happens(seed in any::<u64>(), script in prop::collection::vec((0..20_000u32, act()), 1..40)) {
        play(seed, &script);
    }

    #[test]
    fn a_restart_under_a_link_is_recovered(
        seed in any::<u64>(),
        script in prop::collection::vec((0..20_000u32, act()), 0..20),
        cause in prop_oneof![Just(ResetCause::PowerOn), Just(ResetCause::Watchdog), Just(ResetCause::Brownout), Just(ResetCause::Updater)],
    ) {
        restart_under_a_link(seed, &script, cause);
    }
}

/// Fixed seeds, so that every run covers the same ground as well as new.
#[test]
fn the_invariants_hold_over_hours() {
    for seed in 0..8 {
        let mut rng = wrist_ble_sim::rng::Rng::new(seed);
        let acts = [
            Act::Arrive(Os::Linux, Keys::Bonded),
            Act::Arrive(Os::Mac, Keys::Bonded),
            Act::Arrive(Os::Android, Keys::None),
            Act::Join(Os::Android, Keys::Bonded),
            Act::Join(Os::Mac, Keys::None),
            Act::Leave,
            Act::Leave,
            Act::LeaveOther,
            Act::Power(Power::Cable),
            Act::Power(Power::Battery),
            Act::Answer(true),
            Act::Reset,
            Act::LoseEvents(2),
            Act::Reboot(ResetCause::Updater),
            Act::Reboot(ResetCause::Watchdog),
        ];
        let last = u32::try_from(acts.len() - 1).unwrap_or(0);
        let script: Vec<(u32, Act)> = (0..400).map(|_| (rng.range(0, 60_000), acts[rng.range(0, last) as usize])).collect();
        play(seed, &script);
    }
}

#[test]
fn a_reboot_under_a_start_is_started_again_at_once() {
    play(73_839_474_304_694_654, &[(0, Act::Reset), (0, Act::Reboot(ResetCause::Watchdog))]);
}

/// What befalls a locked watch with a strap: `On` and `Off` are the strap worn and taken off.
#[derive(Clone, Copy, Debug)]
enum Worn {
    On,
    Off,
    Want(bool),
    Workout(bool),
    Retry,
    Radio(Act),
}

fn worn() -> impl Strategy<Value = Worn> {
    prop_oneof![
        2 => Just(Worn::On),
        2 => Just(Worn::Off),
        1 => any::<bool>().prop_map(Worn::Want),
        2 => any::<bool>().prop_map(Worn::Workout),
        1 => Just(Worn::Retry),
        // [`run`] counts only its own unknown events, and the core can't put first a phone whose
        // link is among the events lost.
        6 => act().prop_filter_map("not here", |a| (!matches!(a, Act::Unknown | Act::LoseEvents(_))).then_some(Worn::Radio(a))),
    ]
}

/// The directed starts taken with the strap's link live, and with its search stopped.
fn play_worn(seed: u64, script: &[(u32, Worn)]) -> [usize; 2] {
    use wrist_ble::policy::peripheral::Stage;
    let strap = Sensor { hangs_up_after: seed.is_multiple_of(4).then_some(Millis::secs(70)), ..Sensor::strap(3) };
    let want = Want { profile: &HEART_RATE, peer: strap.addr, priority: 0 };
    let mut s = Sim::started(seed, on(Power::Battery));
    let mut worn = None;
    let mut notes = 0;
    let mut taken = [0; 2];
    for &(wait, a) in script.iter().chain([(120_000, Worn::Off)].iter()) {
        for _ in 0..wait / 1_000 {
            s.run_for(Millis(1_000));
            let stage = s.core.state.peers[0].map(|p| p.machine.stage);
            for (_, n) in &s.fake.notes[notes..] {
                let Note::Submitted { op: Op::Advertise(Some(a)), .. } = n else { continue };
                if let (Some(Admits::One(_)), Some(stage)) = (a.admits, stage) {
                    taken[0] += usize::from(matches!(stage, Stage::Live { .. }));
                    taken[1] += usize::from(matches!(stage, Stage::Stopped(_)));
                }
            }
            notes = s.fake.notes.len();
        }
        s.run_for(Millis(wait % 1_000));
        let g = *s.core.goals();
        match a {
            Worn::On => worn = worn.or_else(|| Some(s.fake.sensor_on(strap))),
            Worn::Off => {
                if let Some(i) = worn.take() {
                    s.fake.sensor_off(i);
                }
            }
            Worn::Want(yes) => s.goals(Goals { peripherals: [yes.then_some(want), None, None], ..g }),
            Worn::Workout(yes) => s.goals(Goals { workout: yes, ..g }),
            Worn::Retry => s.input(Input::Retry(0)),
            Worn::Radio(a) => run(&mut s, &[(0, a)]),
        }
    }
    taken
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn the_invariants_hold_beside_a_strap(seed in any::<u64>(), script in prop::collection::vec((0..60_000u32, worn()), 1..40)) {
        let start = [(0, Worn::Want(true)), (0, Worn::On)];
        play_worn(seed, &[&start[..], &script].concat());
    }
}

#[test]
fn the_invariants_hold_beside_a_strap_for_hours() {
    let mut taken = [0; 2];
    for seed in 0..8 {
        let mut rng = wrist_ble_sim::rng::Rng::new(seed);
        let acts = [
            Worn::On,
            Worn::On,
            Worn::Off,
            Worn::Want(true),
            Worn::Workout(false),
            Worn::Workout(false),
            Worn::Workout(true),
            Worn::Retry,
            Worn::Radio(Act::Arrive(Os::Linux, Keys::Bonded)),
            Worn::Radio(Act::Arrive(Os::Mac, Keys::Bonded)),
            Worn::Radio(Act::Leave),
            Worn::Radio(Act::Leave),
            Worn::Radio(Act::Power(Power::Cable)),
            Worn::Radio(Act::Power(Power::Battery)),
            Worn::Radio(Act::Reset),
        ];
        let last = u32::try_from(acts.len() - 1).unwrap_or(0);
        let start = [(0, Worn::Want(true)), (0, Worn::On)];
        let script: Vec<(u32, Worn)> = (0..300).map(|_| (rng.range(0, 240_000), acts[rng.range(0, last) as usize])).collect();
        let [live, stopped] = play_worn(seed, &[&start[..], &script].concat());
        taken = [taken[0] + live, taken[1] + stopped];
    }
    assert!(taken.iter().all(|&n| n > 100), "{taken:?}");
}
