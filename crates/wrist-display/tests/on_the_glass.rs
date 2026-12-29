//! The rules of what is drawn inside the blue ring, held by the workout page at its extremes.

#![allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]

use core::num::NonZeroU8;

use inscribed_disc::audit::off_glass;
use inscribed_disc::{Abgr2222, Clip, Surface};
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::plan::{Conflict, PlanHealth};
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as CoreStatus};
use wrist_ble::Millis;
use wrist_display::glass::pages::{compose_workout, render, Date, Faces, NextRoute, Recording, Short, Workout, ATKINSON, EN_GB, POPPINS};
use wrist_display::glass::peers::Sensor;
use wrist_display::glass::text::{Glass, Placed};
use wrist_display::glass::{ring, HEIGHT, MARGIN, RING_INSET, RING_STROKE, WIDTH};
use wrist_logic::gnss::State as Gnss;
use wrist_logic::workout::{Ended, Loss, Refusal};

const W: usize = WIDTH as usize;
const H: usize = HEIGHT as usize;
const WI: i32 = WIDTH as i32;
const HI: i32 = HEIGHT as i32;
const BLACK: u8 = 0;
const FAMILIES: [&Faces; 2] = [&POPPINS, &ATKINSON];
/// The longest recording the page is drawn for.
const LONGEST_S: u32 = 99 * 3600 + 59 * 60 + 59;

/// The workout page at its extremes, with a strap in each state and none, in both typefaces.
fn every_page() -> Vec<(String, (Glass, Short))> {
    let sensors: Vec<_> = peer_states().into_iter().map(|(name, state)| (name, Sensor::of(&core(state)))).chain([("none", Sensor::NONE)]).collect();
    let mut all = Vec::new();
    for faces in FAMILIES {
        for (what, recording) in workouts() {
            for (strap, sensor) in &sensors {
                let w = Workout::of(sensor, recording);
                all.push((format!("{}/{what}-{strap}", faces.name), compose_workout(&w, &EN_GB, faces)));
                if matches!(recording, Recording::Ready { .. }) {
                    all.push((format!("{}/{what}-{strap}-unarchived", faces.name), compose_workout(&w.with_unarchived(true), &EN_GB, faces)));
                }
                if (faces.name == ATKINSON.name || sensor.reading.is_none()) && matches!(recording, Recording::Running { confirm: false, .. }) {
                    all.push((format!("{}/{what}-{strap}-full-in", faces.name), compose_workout(&w.with_full_in(Some(30)), &EN_GB, faces)));
                    for loss in [Loss::Now, Loss::Earlier] {
                        all.push((format!("{}/{what}-{strap}-loss-{loss:?}", faces.name), compose_workout(&w.with_loss(Some(loss)), &EN_GB, faces)));
                    }
                }
            }
        }
    }
    all
}

/// The workout page's extremes: every refusal, the widest room and recording, the stop's
/// question, and a start's warnings.
fn workouts() -> Vec<(String, Recording)> {
    let mut all = vec![("ready-unmounted".to_owned(), Recording::Ready { room_s: None, refused: None, route: None })];
    for refused in [None, Some(Refusal::Clock), Some(Refusal::Log)] {
        all.push((format!("ready-{refused:?}"), Recording::Ready { room_s: Some(99 * 3600 + 59 * 60), refused, route: None }));
    }
    for (elapsed_s, laps) in [(0, 0), (1, 1), (LONGEST_S, 9_999)] {
        all.push((format!("running-{elapsed_s}-{laps}"), Recording::Running { elapsed_s, laps, confirm: false, route: None }));
    }
    for route in gnss_extremes() {
        for (elapsed_s, laps) in [(0, 0), (LONGEST_S, 9_999)] {
            all.push((format!("running-{elapsed_s}-{laps}-{route:?}"), Recording::Running { elapsed_s, laps, confirm: false, route: Some(route) }));
        }
    }
    all.push(("confirm".to_owned(), Recording::Running { elapsed_s: 1, laps: 1, confirm: true, route: None }));
    all.push(("confirm-route".to_owned(), Recording::Running { elapsed_s: 1, laps: 1, confirm: true, route: Some(Gnss::Fixed { sats: NonZeroU8::new(8) }) }));
    for route in [NextRoute::Off, NextRoute::On(None), NextRoute::On(Some(Gnss::Silent))] {
        for refused in [None, Some(Refusal::Clock), Some(Refusal::Log)] {
            all.push((format!("ready-route-{route:?}-{refused:?}"), Recording::Ready { room_s: Some(99 * 3600 + 59 * 60), refused, route: Some(route) }));
        }
        all.push((format!("ready-route-{route:?}-unmounted"), Recording::Ready { room_s: None, refused: None, route: Some(route) }));
    }
    for left in [0, 4, 888] {
        all.push((format!("warning-{left}"), Recording::Warning { left }));
    }
    for why in [Ended::Full, Ended::Lost, Ended::Cut] {
        all.push((format!("ended-{why:?}"), Recording::Ended(why)));
    }
    all
}

/// Each receiver state at its narrowest and widest, its times widest under an hour and at the
/// longest recording.
fn gnss_extremes() -> [Gnss; 10] {
    [
        Gnss::Starting,
        Gnss::Searching { s: 0 },
        Gnss::Searching { s: 3_599 },
        Gnss::Searching { s: LONGEST_S },
        Gnss::Fixed { sats: None },
        Gnss::Fixed { sats: NonZeroU8::new(1) },
        Gnss::Fixed { sats: NonZeroU8::new(u8::MAX) },
        Gnss::Lost { s: 3_599 },
        Gnss::Lost { s: LONGEST_S },
        Gnss::Silent,
    ]
}

/// Every kind of peripheral status, at its widest.
fn peer_states() -> Vec<(&'static str, PeerState)> {
    let s = Millis::secs;
    vec![
        ("finding", PeerState::Finding { slow: false, since: s(12) }),
        ("finding-slow", PeerState::Finding { slow: true, since: s(12) }),
        ("connecting", PeerState::Connecting),
        ("live", PeerState::Live { value: 188, age: Millis(800), current: true }),
        ("live-stale", PeerState::Live { value: 188, age: Millis(4_900), current: false }),
        ("unstable", PeerState::Unstable { value: Some(188), age: Millis(800), current: true }),
        ("unstable-stale", PeerState::Unstable { value: Some(188), age: s(28), current: false }),
        ("unstable-none", PeerState::Unstable { value: None, age: s(40), current: false }),
        ("idle", PeerState::Idle),
        ("no-contact", PeerState::NoContact),
        ("quiet", PeerState::Quiet { value: Some(188), age: s(28) }),
        ("quiet-none", PeerState::Quiet { value: None, age: s(28) }),
        ("reconnecting", PeerState::Reconnecting { since: s(12), attempts: u16::MAX }),
        ("rechecking", PeerState::Rechecking { left: Some(s(9)) }),
        ("not-found", PeerState::Stopped(StopReason::NotFound)),
        ("kept-dropping", PeerState::Stopped(StopReason::KeptDropping)),
        ("pairing-failed", PeerState::Stopped(StopReason::PairingFailed)),
        ("busy", PeerState::Busy(Conflict::Transfer)),
        ("incompatible", PeerState::Incompatible),
    ]
}

/// The core's status with one heart-rate strap in `state`.
fn core(state: PeerState) -> CoreStatus {
    let mut peers = [None; 3];
    peers[0] = Some(PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
    CoreStatus { radio: RadioStatus::Ok, phone: PhoneStatus::Connected, links: [None; 2], peers, plan: PlanHealth::Ok, drift: Millis(0), pairing: wrist_ble::policy::status::Admission::Locked }
}

fn text_frame(glass: &Glass, clip: Clip) -> Vec<u8> {
    let mut fb = vec![BLACK; W * H];
    let mut surface = match clip {
        Clip::Disc => Surface::<Abgr2222>::round(&mut fb, WIDTH, HEIGHT),
        Clip::Rect => Surface::<Abgr2222>::rect(&mut fb, WIDTH, HEIGHT),
    }
    .unwrap();
    glass.draw_with(&mut surface, Abgr2222::WHITE);
    fb
}

fn texts(glass: &Glass) -> Vec<&str> {
    glass.lines().map(Placed::text).collect()
}

#[test]
fn no_line_is_cut_short_at_any_extreme() {
    for (name, (glass, short)) in every_page() {
        assert_eq!(short, 0, "{name}: lines {short:#010b} did not fit: {:?}", texts(&glass));
    }
}

#[test]
fn lines_do_not_overlap() {
    for (name, (glass, _)) in every_page() {
        let mut bands: Vec<_> = glass.lines().map(Placed::ink_rows).filter(|r| !r.is_empty()).collect();
        bands.sort_unstable_by_key(|r| r.start);
        for pair in bands.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{name}: lines overlap: {bands:?}");
        }
    }
}

#[test]
fn unclipped_text_is_inside_the_ring() {
    let inside_ring = RING_INSET + i32::try_from(RING_STROKE).unwrap();
    assert!(MARGIN >= inside_ring);
    for (name, (glass, _)) in every_page() {
        let fb = text_frame(&glass, Clip::Rect);
        let off: Vec<_> = off_glass(&fb, WI, HI, inside_ring, BLACK).collect();
        assert!(off.is_empty(), "{name}: {} glyph pixels under the ring or off the glass, first at {:?}", off.len(), off[0]);
    }
}

#[test]
fn the_disc_clip_drops_no_glyph_pixel() {
    for (name, (glass, _)) in every_page() {
        assert!(text_frame(&glass, Clip::Disc) == text_frame(&glass, Clip::Rect), "{name}: glyph pixels lost to the clip");
    }
}

#[test]
fn the_ring_is_on_the_glass() {
    let mut fb = vec![BLACK; W * H];
    let mut surface = Surface::<Abgr2222>::rect(&mut fb, WIDTH, HEIGHT).unwrap();
    ring(&mut surface);
    assert_eq!(off_glass(&fb, WI, HI, 0, BLACK).count(), 0);
    assert!(fb.iter().any(|&b| b != BLACK), "the ring drew nothing");
}

#[test]
fn the_stepwise_render_is_the_same_frame() {
    for (name, (glass, _)) in every_page() {
        let mut whole = vec![BLACK; W * H];
        assert!(render(&mut whole, &glass));
        let mut steps = vec![BLACK; W * H];
        assert!(wrist_display::glass::pages::background(&mut steps));
        for i in 0..glass.len() {
            assert!(wrist_display::glass::pages::draw_line(&mut steps, &glass, i));
        }
        assert!(whole == steps, "{name}: the stepwise frame differs");
        let mut strips = vec![0xA5; W * H];
        let scene = wrist_display::glass::scene::Scene::of(&glass);
        for x in (0..WI).step_by(9) {
            assert!(wrist_display::glass::pages::repaint(&mut strips, &scene, None, x..x + 9));
        }
        assert!(whole == strips, "{name}: the frame repainted in strips differs");
    }
}

#[test]
fn the_background_painted_box_by_box_is_the_background() {
    let mut whole = vec![0x5A; W * H];
    assert!(wrist_display::glass::pages::background(&mut whole));
    for (bw, bh) in [(1, 1), (7, 30), (16, 240), (61, 13), (240, 1), (240, 240)] {
        let mut boxes = vec![0xA5; W * H];
        for y in (-5..HI).step_by(bh) {
            for x in (-3..WI).step_by(bw) {
                let (w, h) = (i32::try_from(bw).unwrap(), i32::try_from(bh).unwrap());
                wrist_display::glass::pages::background_in(&mut boxes, y..y + h, x..x + w);
            }
        }
        assert!(whole == boxes, "boxes of {bw} x {bh}");
    }
}

#[test]
fn a_wrong_sized_buffer_draws_nothing() {
    let mut fb = vec![BLACK; 10];
    assert!(!render(&mut fb, &Glass::new()));
}

#[test]
fn weekdays() {
    let wd = |year, month, day| Date { year, month, day }.weekday();
    assert_eq!(wd(2026, 10, 17), 5);
    assert_eq!(wd(2000, 1, 1), 5);
    assert_eq!(wd(2024, 2, 29), 3);
    assert_eq!(wd(1970, 1, 1), 3);
}
