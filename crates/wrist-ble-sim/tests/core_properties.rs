//! The status's properties over generated traces of the machines.

mod common;

use core::mem::discriminant;

use common::*;
use proptest::prelude::*;
use wrist_ble::{FailureKind, Instant, Millis, PairingStep, Reason};
use wrist_ble::policy::peripheral::{fresh_for, Ctx, Event, Peripheral, Stage, StopReason, GIVE_UP, UNSTABLE_WINDOW};
use wrist_ble::policy::phone::{self, PhoneLink, Security};
use wrist_ble::policy::plan::Conflict;
use wrist_ble::policy::profile::{Contact, Profile, Reading, Silence, CONCEPT2, HEART_RATE};
use wrist_ble::policy::status::{peer_state, status, PeerState, PhoneStatus, HIDE_AFTER};

const SAMPLE: Millis = Millis(100);

/// Within any window this long a peripheral's status row changes at most [`MAX_CHANGES`] times.
const FLICKER_WINDOW: Millis = Millis::secs(10);
const MAX_CHANGES: usize = 3;

/// One step of a trace: the time before it, and two draws that pick its event.
#[derive(Clone, Copy, Debug)]
struct Step {
    gap: Millis,
    roll: u8,
    pick: u8,
}

/// Mostly a strap's second, sometimes a missed reading or a long silence.
fn gap() -> impl Strategy<Value = Millis> {
    prop_oneof![
        70 => 800..1_200u32,
        15 => 1_500..4_500u32,
        10 => 5_000..9_000u32,
        5 => 10_000..25_000u32,
    ]
    .prop_map(Millis)
}

fn steps(len: usize) -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec((gap(), 0..100u8, any::<u8>()).prop_map(|(gap, roll, pick)| Step { gap, roll, pick }), len)
}

fn check(p: &Peripheral, profile: &Profile, now: Instant) -> Result<(), TestCaseError> {
    let s = peer_state(p, profile, now);
    let stopped = p.stage.stopped();
    match s {
        PeerState::Live { current, age, .. } | PeerState::Unstable { current, age, value: Some(_) } => {
            prop_assert!(!current || age <= fresh_for(profile), "{s:?} at {now:?}");
            prop_assert!(age <= HIDE_AFTER, "{s:?} at {now:?}");
        }
        PeerState::Quiet { value: Some(_), age } => prop_assert!(age <= HIDE_AFTER, "{s:?} at {now:?}"),
        _ => {}
    }
    if matches!(s, PeerState::Live { .. }) {
        prop_assert!(p.last.is_some_and(|(at, _)| now.since(at) <= profile.quiet), "{s:?} at {now:?}");
    }
    if matches!(s, PeerState::Live { .. } | PeerState::Unstable { .. } | PeerState::Idle | PeerState::NoContact | PeerState::Quiet { .. }) {
        prop_assert!(matches!(p.stage, Stage::Live { .. }), "{s:?} from {p:?}");
    }
    prop_assert_eq!(s.stopped(), stopped.is_some(), "{:?} from {:?}", s, p);
    match stopped {
        Some(StopReason::Incompatible) => prop_assert_eq!(s, PeerState::Incompatible),
        Some(r) => prop_assert_eq!(s, PeerState::Stopped(r)),
        None => {}
    }
    if p.stage == Stage::Off {
        prop_assert_eq!(s, PeerState::Off);
    }
    Ok(())
}

/// Ticks at every deadline and checks the status every [`SAMPLE`] up to `to`.
fn advance(mut p: Peripheral, ctx: &Ctx<'_>, mut now: Instant, to: Instant) -> Result<Peripheral, TestCaseError> {
    while now < to {
        let sample = (now + SAMPLE).min(to);
        while let Some(due) = p.deadline(ctx, now).filter(|&d| d <= sample) {
            let next = p.step(ctx, due.max(now), Event::Tick);
            prop_assert!(due > now || next != p, "stuck at {now:?} with {p:?}");
            now = due.max(now);
            p = next;
            check(&p, ctx.profile, now)?;
        }
        now = sample;
        check(&p, ctx.profile, now)?;
    }
    Ok(p)
}

fn event(step: Step, p: &Peripheral, readings: bool) -> Option<Event> {
    let Step { roll, pick, .. } = step;
    let link = sensor();
    let reason = [Reason::CONN_TIMEOUT, Reason::REMOTE_USER_TERMINATED_CONN, Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT][usize::from(pick % 3)];
    Some(match p.stage {
        _ if roll < 2 => Event::Busy(Conflict::Transfer),
        _ if roll < 3 => Event::Unwant,
        Stage::Off => Event::Want,
        Stage::Busy(_) if roll < 50 => Event::Free,
        _ if p.stage.stopped().is_some() && roll < 10 => Event::Retry,
        Stage::Seeking { .. } if roll < 40 => Event::LinkUp(link),
        Stage::Seeking { .. } if roll < 60 => Event::ConnectFailed([FailureKind::NotEstablished, FailureKind::Timeout][usize::from(pick % 2)]),
        Stage::Linked { .. } if roll < 10 => Event::LinkDown(link, reason),
        Stage::Linked { .. } if roll < 13 => Event::ProcedureFailed,
        Stage::Linked { .. } => [Event::Secured(roll < 90), Event::Discovered(roll < 85), Event::Subscribed(roll < 90)][usize::from(pick % 3)],
        Stage::Live { .. } if roll < 6 => Event::LinkDown(link, reason),
        Stage::Live { .. } if roll < 8 => Event::Broken,
        Stage::Live { .. } if readings => {
            let contact = if roll < 10 { Contact::Lost } else { Contact::Detected };
            Event::Reading(Reading { value: 60 + u16::from(pick), contact })
        }
        Stage::Dropping { .. } => Event::LinkDown(link, Reason::CONN_TERMINATED_BY_LOCAL_HOST),
        _ => return None,
    })
}

/// Drives a peripheral that links but never delivers a reading through `trace`, the bound of an
/// idle sensor counted from its last steady link's loss.
fn never_delivers(profile: &'static Profile, trace: &[Step]) -> Result<(), TestCaseError> {
    let c = ctx(profile);
    let idle = profile.silence == Silence::Idle;
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    let mut now = t(0);
    let mut from = t(0);
    let mut lost: Option<Instant> = None;
    for &step in trace {
        if matches!(p.stage, Stage::Stopped(_)) {
            break;
        }
        let to = now + step.gap;
        p = advance(p, &c, now, to)?;
        now = to;
        let delivered = match event(step, &p, false) {
            Some(Event::Busy(_) | Event::Unwant | Event::Retry | Event::Want) | None => false,
            Some(e) => {
                let was = p.stage;
                p = p.step(&c, now, e);
                match (was, e) {
                    (Stage::Linked { .. }, Event::LinkDown(_, Reason::CONN_FAILED_SYNCHRONIZATION_TIMEOUT)) => {}
                    (Stage::Linked { .. } | Stage::Live { .. }, Event::LinkDown(..)) | (Stage::Live { .. }, Event::Broken) => {
                        let steady = lost.replace(now).is_none_or(|l| now.since(l) >= UNSTABLE_WINDOW);
                        if idle && steady && matches!(was, Stage::Live { .. }) {
                            from = now;
                        }
                    }
                    _ => {}
                }
                // An idle sensor's link broken off past the limit is still to be hung up.
                !(idle && matches!((was, e), (Stage::Live { .. }, Event::Broken)))
            }
        };
        // A drop ends when the chip says so, which a step the trace discards puts off: past the
        // limit the peripheral is stopped, or waiting on a drop the chip has not yet ended.
        let reached = match p.stage {
            Stage::Stopped(_) => true,
            Stage::Dropping { .. } => !delivered,
            Stage::Live { .. } => idle,
            _ => false,
        };
        prop_assert!(reached || now <= from + GIVE_UP + Millis::secs(26), "{}: {p:?} at {now:?}", profile.kind.key());
    }
    Ok(())
}

/// An idle sensor's link that breaks past the give-up, having broken before: hung up, and not
/// sought again.
#[test]
fn an_unsteady_link_that_breaks_past_the_give_up_is_not_sought_again() {
    let c = ctx(&CONCEPT2);
    let mut p = Peripheral::default().step(&c, t(0), Event::Want);
    let up = |p: Peripheral, ms| [Event::LinkUp(sensor()), Event::Secured(true), Event::Discovered(true), Event::Subscribed(true)].into_iter().fold(p, |p, e| p.step(&c, t(ms), e));
    for ms in [100_000, 250_000] {
        p = up(p, ms - 1_000).step(&c, t(ms), Event::Broken).step(&c, t(ms + 100), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    }
    p = up(p, 390_000);
    assert!(matches!(p.stage, Stage::Live { .. }), "{p:?}");
    p = p.step(&c, t(420_000), Event::Broken);
    assert!(matches!(p.stage, Stage::Dropping { .. }), "{p:?}");
    p = p.step(&c, t(420_100), Event::LinkDown(sensor(), Reason::CONN_TERMINATED_BY_LOCAL_HOST));
    assert!(matches!(p.stage, Stage::Stopped(_)), "{p:?}");
}

/// A link set up and failed just before the give-up, whose drop the chip ends only after a
/// step of its own: the drop ends past the give-up.
#[test]
fn a_drop_that_ends_past_the_give_up_is_not_sought_again() {
    let step = |gap: u32, roll: u8, pick: u8| Step { gap: Millis(gap), roll, pick };
    let mut trace = vec![step(24_000, 99, 0); 12];
    trace.extend([
        step(10_000, 99, 0),
        step(500, 20, 0),
        step(1_000, 11, 0),
        step(24_999, 0, 0),
        step(2_000, 50, 0),
        step(1_000, 50, 0),
    ]);
    never_delivers(&HEART_RATE, &trace).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn peripheral_status_follows_its_state(idle in any::<bool>(), workout in any::<bool>(), trace in steps(400)) {
        let profile: &'static Profile = if idle { &CSC } else { &HR };
        let c = Ctx { workout, ..ctx(profile) };
        let mut p = Peripheral::default();
        let mut now = t(0);
        for step in trace {
            let to = now + step.gap;
            p = advance(p, &c, now, to)?;
            now = to;
            if let Some(e) = event(step, &p, true) {
                p = p.step(&c, now, e);
                check(&p, profile, now)?;
            }
            prop_assert_eq!(p.step(&c, now, Event::Retry) != p, p.stage.stopped().is_some(), "{:?}", p);
        }
    }

    #[test]
    fn a_peripheral_that_never_delivers_stops_in_bounded_time(trace in steps(2_000)) {
        never_delivers(&HEART_RATE, &trace)?;
        never_delivers(&CONCEPT2, &trace)?;
    }

    #[test]
    fn phone_connected_only_when_up_and_encrypted(trace in prop::collection::vec((0..8_000u32, 0..12u8, any::<u32>()), 300)) {
        let mut state = ready(t(0));
        let mut now = t(0);
        for (gap, kind, value) in trace {
            now = now + Millis(gap);
            let e = match kind {
                0 => phone::Event::LinkUp(phone(), peer()),
                1 => phone::Event::LinkDown(phone()),
                2 => phone::Event::Encryption(phone(), value % 4 != 0),
                3 => phone::Event::Pairing(phone(), PairingStep::Numeric(wrist_ble::SixDigits::from_low_digits(value))),
                4 => phone::Event::Pairing(phone(), PairingStep::Failed(None)),
                5 => phone::Event::BondLost(phone()),
                // The digits asked, mostly.
                6 => {
                    let asked = match state.phones.ask() {
                        Some(phone::Ask::Compare(v)) if value % 3 != 0 => v,
                        _ => wrist_ble::SixDigits::from_low_digits(value),
                    };
                    phone::Event::Answer(asked, value % 2 == 0)
                }
                // What a resync found after lost events: encrypted, not, or the chip couldn't say.
                7 => phone::Event::Resynced(phone(), [Some(true), Some(false), None][(value % 3) as usize]),
                _ => phone::Event::Tick,
            };
            state.phones = state.phones.step(now, e).0;
            if state.phones.deadline().is_some_and(|due| due <= now) {
                state.phones = state.phones.step(now, phone::Event::Tick).0;
                prop_assert!(state.phones.deadline().is_none_or(|d| d > now), "stuck {:?}", state.phones);
            }
            let s = status(&state, now).phone;
            if s == PhoneStatus::Connected {
                prop_assert!(matches!(state.phones.first(), Some(l) if l.security == Security::Secure), "{s:?}");
            }
            if matches!(s, PhoneStatus::Pairing { .. }) {
                prop_assert!(matches!(state.phones.first(), Some(l) if matches!(l.security, Security::Pairing { .. })), "{s:?}");
            }
            if state.phones.any() {
                prop_assert!(!matches!(s, PhoneStatus::Discoverable { .. } | PhoneStatus::Unreachable { .. }), "{s:?}");
            }
            if matches!(state.phones.first(), Some(l) if l.security == Security::Unknown) {
                prop_assert!(!state.phones.first().is_some_and(PhoneLink::may_ask_params), "{:?}", state.phones);
            }
            // Held unsecured, a link is waiting on something that will end the wait.
            if matches!(state.phones.first(), Some(l) if l.security == Security::Unsecured) && !state.phones.first().is_some_and(PhoneLink::may_ask_params) {
                prop_assert!(state.phones.deadline().is_some(), "held for life: {:?}", state.phones);
            }
        }
    }

    #[test]
    fn a_live_link_does_not_flicker_whatever_its_readings_do(gaps in prop::collection::vec(gap(), 1_800)) {
        let c = ctx(&HR);
        let mut p = live(&c, t(0));
        let mut changes: Vec<Instant> = Vec::new();
        let mut last = discriminant(&peer_state(&p, &HR, t(0)));
        let mut now = t(0);
        let mut gaps = gaps.into_iter();
        let mut next_reading = gaps.next().map(|g| now + g);
        while let Some(reading) = next_reading {
            if !matches!(p.stage, Stage::Live { .. }) {
                break;
            }
            now = now + SAMPLE;
            if now >= reading {
                p = p.step(&c, reading, bpm(70));
                next_reading = gaps.next().map(|g| reading + g);
            }
            if let Some(due) = p.deadline(&c, now).filter(|&d| d <= now) {
                p = p.step(&c, due, Event::Tick);
            }
            let class = discriminant(&peer_state(&p, &HR, now));
            if class != last {
                last = class;
                changes.push(now);
                let recent = changes.iter().filter(|&&at| now.since(at) < FLICKER_WINDOW).count();
                prop_assert!(recent <= MAX_CHANGES, "{recent} changes in 10 s by {now:?}: {:?}", peer_state(&p, &HR, now));
            }
        }
    }
}
