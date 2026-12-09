//! The core, on the simulator's menu, asks for the driver's timing
//! (`wrist_bluenrg2::wake::ble::timing`): one policy, so changing it changes both.

use wrist_ble::{AddrKind, BdAddr, ConnHandle, Duration, Instant, LeConnRole, LinkParams, Op, OpId, PeerAddr, RadioEvent};
use wrist_ble::policy::engine::{Core, Input};
use wrist_ble::policy::goals::{Goals, PhoneGoal, Power};
use wrist_bluenrg2::INFO;
use wrist_bluenrg2::shadow::menu::MENU;
use wrist_bluenrg2::{Scheduler, CAPABILITIES};
use wrist_bluenrg2::wake::ble::{self as wake, timing};

const POWER: [(Power, wake::Power); 2] = [(Power::Cable, wake::Power::Cable), (Power::Battery, wake::Power::Battery)];

fn goals(power: Power, link: Power) -> Goals {
    Goals { radio_on: true, power, phone: PhoneGoal { link, ..Goals::OFF.phone }, ..Goals::OFF }
}

/// Every operation the core submits, each accepted at once and every advertising op done.
fn run(core: &mut Core<'static>, ops: &mut Vec<Op>, now: u64, input: Input) {
    let mut out = core.step(Instant(now), input);
    while let Some(op) = out.op {
        ops.push(op);
        let id = OpId(u16::try_from(ops.len()).unwrap());
        out = core.step(Instant(now), Input::Submitted(Ok(id)));
        if matches!(op, Op::Advertise(_)) {
            out = core.step(Instant(now), Input::Radio(RadioEvent::Done(id, Ok(wrist_ble::Outcome::Done))));
        }
    }
}

#[test]
fn the_core_asks_the_phone_for_the_drivers_timing() {
    // A link that fits neither ask, so the core always asks.
    let params = LinkParams { interval: Duration::from_u16(40), latency: 0, timeout: Duration::from_u16(400) };
    let peer = PeerAddr { kind: AddrKind::RANDOM, addr: BdAddr::new([9, 9, 9, 9, 9, 0xC0]) };
    let link = ConnHandle::new(0x801);
    for (power, _) in POWER {
        for (timed, wake_power) in POWER {
            let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
            let mut ops = Vec::new();
            run(&mut core, &mut ops, 0, Input::Goals(goals(power, timed)));
            let start = core.state.chip.starting().expect("a start in flight");
            run(&mut core, &mut ops, 0, Input::Started(start, Ok(INFO)));
            run(&mut core, &mut ops, 100, Input::Radio(RadioEvent::LinkUp { link, role: LeConnRole::Peripheral, peer, params: Some(params) }));
            run(&mut core, &mut ops, 2_000, Input::Radio(RadioEvent::Encryption { link, on: Ok(true) }));
            let asked = ops.iter().find_map(|op| match op {
                Op::UpdateParams(l, p) if *l == link => Some(*p),
                _ => None,
            });
            let asked = asked.unwrap_or_else(|| panic!("{power:?}, timed {timed:?}: no ask in {ops:?}"));
            let t = timing(wake_power);
            let got = (asked.interval_min().as_u16(), asked.interval_max().as_u16(), asked.latency(), asked.timeout().as_u16());
            assert_eq!(got, (t.interval_min, t.interval_max, t.latency, t.timeout), "{power:?}, timed {timed:?}");
        }
    }
}

/// With no central link the core advertises at the power source's interval, whatever the phone's
/// link is timed for.
#[test]
fn the_core_advertises_at_the_drivers_interval() {
    for (power, wake_power) in POWER {
        for (timed, _) in POWER {
            let mut core = Core::new(&CAPABILITIES, &Scheduler, &MENU);
            let mut ops = Vec::new();
            run(&mut core, &mut ops, 0, Input::Goals(goals(power, timed)));
            let start = core.state.chip.starting().expect("a start in flight");
            run(&mut core, &mut ops, 0, Input::Started(start, Ok(INFO)));
            let Some(Op::Advertise(Some(a))) = ops.first() else { panic!("{ops:?}") };
            let want = timing(wake_power).advertise;
            assert_eq!((a.interval_min.as_u16(), a.interval_max.as_u16()), (want, want), "{power:?}, timed {timed:?}");
        }
    }
}
