//! A start the chip refuses though its model admits it: the strap is still reached.

use std::cell::RefCell;
use std::rc::Rc;

use wrist_ble::policy::engine::Tell;
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power, Want};
use wrist_ble::policy::invariants::Watched;
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::{Activities, Change, Millis, Op, SchedKind};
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
