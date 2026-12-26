//! A start the chip refuses though its model admits it: the strap is still reached.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wrist_ble::policy::engine::Tell;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, Want};
use wrist_ble::policy::invariants::Watched;
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::{Activities, Change, Exclusion, Millis, Op, SchedKind};
use wrist_ble_sim::fake::Note;
use wrist_ble_sim::peers::{Os, Phone, Sensor};
use wrist_ble_sim::sim::{on, Sim};

const BESIDE_STRAP_ON_CABLE: u16 = 792;
const BESIDE_STRAP_ON_BATTERY: u16 = 1_592;

fn advertising_units(a: &Activities) -> Option<u16> {
    a.advertising.map(|a| a.interval.min().as_u16())
}

/// With `phone`, the strap is chosen beside a phone's settled link while a second phone is wanted.
fn strap_chosen(seed: u64, power: Power, phone: bool, refuses: impl Fn(&Activities, &Change) -> bool + 'static) -> Sim {
    let g = on(power);
    let g = Goals { phone: PhoneGoal { beside: true, ..g.phone }, ..g };
    let mut s = Sim::started(seed, g);
    s.fake.sensor_on(Sensor::strap(1));
    if phone {
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
    }
    s.run_for(Millis::secs(20));
    assert_eq!(s.fake.phone_link().is_some(), phone, "seed {seed}: {}", s.line());
    s.fake.diverge(Box::new(move |a, c| refuses(a, c).then_some(SchedKind::LengthFailed)));
    s.goals(Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..g });
    s.run_for(Millis::secs(30));
    s
}

fn asked(s: &Sim, pick: impl Fn(&Op) -> bool) -> usize {
    s.fake.notes.iter().filter(|(_, n)| matches!(n, Note::Submitted { op, .. } if pick(op))).count()
}

fn linked_beside_advertising(s: &Sim, seed: u64) {
    assert_eq!(s.fake.activities().centrals(), 1, "seed {seed}: the strap has no link: {}\n{}", s.line(), s.report());
    assert!(s.fake.advertising().is_some() && s.core.counters.resets == 0, "seed {seed}: {}", s.line());
    assert_eq!(asked(s, |op| *op == Op::CancelConnect), 0, "seed {seed}: an attempt was cancelled\n{}", s.report());
}

#[test]
fn a_connect_refused_once_beside_advertising_is_made_beside_another_interval() {
    for (power, units) in [(Power::Cable, BESIDE_STRAP_ON_CABLE), (Power::Battery, BESIDE_STRAP_ON_BATTERY)] {
        for phone in [true, false] {
            for seed in 0..20 {
                let beside = Rc::new(RefCell::new(Vec::new()));
                let tried = Rc::clone(&beside);
                let s = strap_chosen(seed, power, phone, move |a, c| {
                    let connect = matches!(c, Change::Initiate(Some(_)));
                    if connect {
                        tried.borrow_mut().push(advertising_units(a));
                    }
                    connect && tried.borrow().len() == 1
                });
                let beside = beside.borrow();
                assert!(matches!(beside[..], [Some(first), Some(then)] if first == units && then != units), "seed {seed}: {beside:?}");
                assert_eq!(s.core.counters.divergences, 1, "seed {seed}: the test's premise");
                linked_beside_advertising(&s, seed);
                assert_eq!(advertising_units(s.fake.activities()), Some(units), "seed {seed}: {}", s.line());
            }
        }
    }
}

#[test]
fn a_connect_refused_beside_any_advertising_is_made_with_none() {
    for power in [Power::Cable, Power::Battery] {
        for seed in 0..20 {
            let s = strap_chosen(seed, power, true, |a, c| matches!(c, Change::Initiate(Some(_))) && a.advertising.is_some());
            linked_beside_advertising(&s, seed);
        }
    }
}

#[test]
fn advertising_refused_leaves_the_strap_its_link() {
    for (power, units) in [(Power::Cable, BESIDE_STRAP_ON_CABLE), (Power::Battery, BESIDE_STRAP_ON_BATTERY)] {
        for (phone, all) in [(true, false), (true, true), (false, false)] {
            for seed in 0..20 {
                let s = strap_chosen(seed, power, phone, move |a, c| {
                    matches!(c, Change::Advertise(Some(p)) if all || p.interval.min().as_u16() == units) && a.centrals() == 0
                });
                assert!(s.core.counters.divergences > 0, "seed {seed}: the test's premise");
                linked_beside_advertising(&s, seed);
            }
        }
    }
}

#[test]
fn in_a_workout_a_connect_refused_beside_any_advertising_is_made_with_none() {
    for power in [Power::Cable, Power::Battery] {
        for seed in 0..20 {
            let g = Goals { workout: true, ..on(power) };
            let mut s = Sim::started(seed, g);
            s.fake.sensor_on(Sensor::strap(1));
            s.fake.diverge(Box::new(|a, c| (matches!(c, Change::Initiate(Some(_))) && a.advertising.is_some()).then_some(SchedKind::LengthFailed)));
            s.goals(Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..g });
            s.run_for(Millis::secs(10));
            linked_beside_advertising(&s, seed);
        }
    }
}

#[test]
fn a_strap_is_reached_again_beside_another_whose_retime_is_refused() {
    for power in [Power::Cable, Power::Battery] {
        for seed in 0..20 {
            let g = on(power);
            let mut s = Sim::started(seed, g);
            s.fake.sensor_on(Sensor::strap(1));
            let other = s.fake.sensor_on(Sensor::strap(2));
            s.fake.diverge(Box::new(|_, c| matches!(c, Change::Retime { .. }).then_some(SchedKind::NewIntervalFailed)));
            let want = |n, priority| Some(Want { profile: &HEART_RATE, peer: Sensor::strap(n).addr, priority });
            s.goals(Goals { peripherals: [want(1, 0), want(2, 1), None], ..g });
            s.run_for(Millis::secs(20));
            assert_eq!(s.fake.activities().centrals(), 2, "seed {seed}: the test's premise: {}", s.line());
            s.fake.sensor_off(other);
            s.run_for(Millis::secs(15));
            assert_eq!(s.fake.activities().centrals(), 1, "seed {seed}: the test's premise: {}", s.line());
            s.fake.sensor_on(Sensor::strap(2));
            s.run_for(Millis::secs(60));
            assert_eq!(s.fake.activities().centrals(), 2, "seed {seed}: not reached again: {}\n{}", s.line(), s.report());
        }
    }
}

#[test]
fn time_hidden_for_a_strap_in_a_workout_raises_no_alarm() {
    let connect = |a: &Activities, c: &Change| matches!(c, Change::Initiate(Some(_))) && a.advertising.is_some();
    let advertise = |a: &Activities, c: &Change| matches!(c, Change::Advertise(Some(_))) && a.centrals() > 0;
    for (present, refuses) in [(false, connect as fn(&Activities, &Change) -> bool), (true, advertise)] {
        for seed in 0..20 {
            let g = Goals { workout: true, ..on(Power::Cable) };
            let mut s = Sim::started(seed, g);
            let strap = present.then(|| s.fake.sensor_on(Sensor::strap(1)));
            s.fake.diverge(Box::new(move |a, c| refuses(a, c).then_some(SchedKind::LengthFailed)));
            let g = Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..g };
            s.goals(g);
            s.run_for(Millis::secs(14));
            if let Some(i) = strap {
                // A new power source has advertising start again, now beside the strap's link.
                s.power(Power::Battery);
                s.run_for(Millis::secs(14));
                assert!(s.fake.advertising().is_none(), "seed {seed}: the test's premise: {}", s.line());
                // The same goals again: the checks allow the plan its time to be reached anew.
                s.power(Power::Battery);
                s.fake.sensor_off(i);
                s.run_for(Millis::secs(14));
            }
            assert!(!s.tells.iter().any(|(_, t)| *t == Tell::Alarm(Watched::Reachable)), "seed {seed}, present {present}: {:?} {}", s.tells, s.line());
        }
    }
}

/// How the driver reads the chip's `0x46` and `0x0C` for a link out.
const EXCLUDED: [SchedKind; 2] = [SchedKind::Excluded(Exclusion::NoInitiateWhileInitiating), SchedKind::Excluded(Exclusion::NoInitiateWhileScanning)];

/// The first `times` links out are refused with `kind`, on a chip whose strap is chosen.
fn links_out_refused(power: Power, kind: SchedKind, times: u32, phone: bool) -> Sim {
    let g = on(power);
    let mut s = Sim::started(1, g);
    if phone {
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
        s.run_for(Millis::secs(60));
    }
    let left = Cell::new(times);
    s.fake.diverge(Box::new(move |_, c| {
        let refuses = matches!(c, Change::Initiate(Some(_))) && left.get() > 0;
        left.set(left.get() - u32::from(refuses));
        refuses.then_some(kind)
    }));
    s.goals(Goals { peripherals: [Some(Want { profile: &HEART_RATE, peer: Sensor::strap(1).addr, priority: 0 }), None, None], ..g });
    s
}

/// A link out excluded for what the chip was doing just then, however often it is, rules out no
/// setting for good: the strap is reached in the same radio state, with no restart.
#[test]
fn a_link_out_refused_for_the_moment_is_asked_again() {
    for kind in EXCLUDED {
        for (power, phone) in [(Power::Battery, false), (Power::Battery, true), (Power::Cable, false), (Power::Cable, true)] {
            for times in 1..=6 {
                let mut s = links_out_refused(power, kind, times, phone);
                s.run_for(Millis::secs(5));
                s.fake.sensor_on(Sensor::strap(1));
                s.run_for(Millis::mins(70));
                assert_eq!(s.fake.activities().centrals(), 1, "{kind:?} {power:?} phone {phone}, {times} times: {}", s.line());
                assert_eq!(s.core.counters.resets, 0, "{kind:?} {power:?} phone {phone}, {times} times");
            }
        }
    }
}

/// A chip that never takes a link out is asked ever more rarely, is not restarted for it, and
/// still takes a phone.
#[test]
fn a_link_out_always_refused_costs_little_and_keeps_no_phone_away() {
    for power in [Power::Battery, Power::Cable] {
        let mut s = links_out_refused(power, EXCLUDED[0], u32::MAX, false);
        s.run_for(Millis::mins(60));
        let hour = s.core.counters.submitted;
        s.run_for(Millis::mins(5 * 60));
        let later = s.core.counters.submitted - hour;
        assert!(hour < 120 && later < 120, "{power:?}: {hour} commands in the first hour, {later} in the next five");
        assert!(!s.tells.iter().any(|(_, t)| matches!(t, Tell::Alarm(_))), "{power:?}: {:?}", s.tells);
        assert_eq!(s.core.counters.resets, 0, "{power:?}");
        s.fake.phone_arrives(Phone::new(Os::Android, 1));
        s.run_for(Millis::secs(30));
        assert!(s.core.state.phones.any(), "{power:?}: {}", s.line());
    }
}

/// Refusals add up only while they run: one after the chip took the same link out is a first again.
#[test]
fn a_link_out_taken_since_is_refused_for_no_longer_than_the_first_time() {
    let mut s = links_out_refused(Power::Battery, EXCLUDED[0], 3, true);
    // Refused three times, it is taken once 1, 2 and 4 minutes have passed.
    s.run_for(Millis::mins(6));
    assert!(s.fake.activities().initiating.is_none(), "the test's premise: {}", s.line());
    s.run_for(Millis::secs(61));
    assert!(s.fake.activities().initiating.is_some(), "the test's premise: {}", s.line());
    let g = *s.core.goals();
    s.goals(Goals { peripherals: [None; 3], ..g });
    let left = Cell::new(1);
    s.fake.diverge(Box::new(move |_, c| (matches!(c, Change::Initiate(Some(_))) && left.replace(0) == 1).then_some(EXCLUDED[0])));
    s.goals(g);
    s.run_for(Millis::secs(5));
    assert!(s.fake.activities().initiating.is_none(), "the test's premise: {}", s.line());
    s.run_for(Millis::secs(61));
    assert!(s.fake.activities().initiating.is_some(), "{}", s.line());
}

/// The answer to a link out lost, the chip initiates unrecorded and would refuse the next: it is
/// ended first, so nothing is refused and nothing left running.
#[test]
fn a_link_out_whose_answer_is_lost_is_ended_before_the_next() {
    for power in [Power::Battery, Power::Cable] {
        // The cancel's own answer lost too.
        for lost in [1, 2] {
            let mut s = links_out_refused(power, EXCLUDED[0], 0, true);
            assert!(s.fake.activities().initiating.is_some(), "the test's premise: {}", s.line());
            let g = *s.core.goals();
            s.goals(Goals { peripherals: [None; 3], ..g });
            s.run_for(Millis::secs(5));
            let before = s.core.counters;
            s.fake.lose_answers(lost);
            s.goals(g);
            s.run_for(Millis::secs(5));
            assert_eq!(s.fake.activities().initiating, s.core.state.radio.initiating, "{power:?}, {lost} lost");
            s.fake.sensor_on(Sensor::strap(1));
            s.run_for(Millis::secs(30));
            assert_eq!(s.fake.activities().centrals(), 1, "{power:?}, {lost} lost: {}", s.line());
            let c = s.core.counters;
            assert_eq!((c.divergences, c.resets, c.refused - before.refused), (before.divergences, before.resets, u32::try_from(lost).unwrap()), "{power:?}: only the lost answers");
        }
    }
}
