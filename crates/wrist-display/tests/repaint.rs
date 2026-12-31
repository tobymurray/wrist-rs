//! Repainting the columns that changed leaves the frame a full render draws, whatever was there.

use wrist_display::glass::face::{compose_choosing, compose_face};
use wrist_logic::tuning::Worn;
use wrist_display::glass::pages::{render, repaint, Clock, Date, Status, EN_GB};
use wrist_display::glass::scene::Scene;
use wrist_display::glass::scheme::{Paint, CORAL};
use wrist_display::glass::sheet::{Look, Side, CLOCK, SMALL, TITLE};
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::text::{strips, Across, Fill, Glass, Line, MAX_GLYPHS};
use wrist_display::glass::{HEIGHT, WIDTH};

const W: usize = WIDTH as usize;
const H: usize = HEIGHT as usize;
const WIDTHS: [usize; 5] = [1, 7, 8, 16, W];

fn pixels(g: &Glass) -> Vec<u8> {
    let mut fb = vec![0u8; W * H];
    assert!(render(&mut fb, g));
    fb
}

fn face(h: u8, m: u8, day: u8, soc_pct: Option<u8>) -> Glass {
    worn(Worn::Rail, h, m, day, soc_pct)
}

fn worn(worn: Worn, h: u8, m: u8, day: u8, soc_pct: Option<u8>) -> Glass {
    let status = Status { clock: Some(Clock { h, m, s: 0 }), date: Some(Date { year: 2026, month: 10, day }), soc_pct, ..Status::default() };
    compose_face(worn, &status, Look::new(Side::Right, &EN_GB)).0
}

/// `fb` repainted from `before` to `after`, a strip of at most `widest` columns at a time, with
/// `after`'s scene laid over whatever `scene` held.
fn step(fb: &mut [u8], scene: &mut Scene, before: Option<&Scene>, after: &Glass, widest: usize) {
    for i in 0..after.len() {
        scene.lay(after, i);
    }
    if after.is_empty() {
        *scene = Scene::new();
    }
    let changed = scene.changed_columns(before);
    for columns in strips(&changed, widest) {
        assert!(repaint(fb, scene, before, columns));
    }
}

fn walk(what: &str, frames: &[Glass]) {
    for widest in WIDTHS {
        let mut fb = vec![0xA5u8; W * H];
        let mut scene = Scene::of(&frames[frames.len() / 2]);
        step(&mut fb, &mut scene, None, &frames[0], widest);
        assert!(fb == pixels(&frames[0]), "{what}: the first frame, strips of {widest}");
        for pair in frames.windows(2) {
            let before = scene.clone();
            step(&mut fb, &mut scene, Some(&before), &pair[1], widest);
            assert!(fb == pixels(&pair[1]), "{what}: {:?} -> {:?}, strips of {widest}", pair[0], pair[1]);
            assert_eq!(scene.changed_columns(Some(&before)), pair[1].changed_columns(Some(&pair[0])));
        }
    }
}

#[test]
fn every_minute_of_a_day() {
    let mut frames: Vec<_> = (0..24).flat_map(|h| (0..60).map(move |m| (h, m))).map(|(h, m)| face(h, m, 27, Some(87))).collect();
    frames.push(face(0, 0, 28, Some(87)));
    walk("the face", &frames);
}

#[test]
fn every_minute_of_a_dial() {
    let frames: Vec<_> = (0..=12).flat_map(|h| (0..60).map(move |m| (h, m))).map(|(h, m)| worn(Worn::Swiss, h, m, 27, Some(87))).collect();
    assert!(WIDTHS.contains(&widest(&frames[0])));
    walk("the dial", &frames);
}

/// The widest strip `g` is cut into.
fn widest(g: &Glass) -> usize {
    g.strips(&[true; W]).map(|s| s.len()).max().unwrap()
}

#[test]
fn a_dial_is_repainted_in_narrower_strips() {
    let (dial, rail) = (worn(Worn::Swiss, 12, 0, 27, Some(87)), face(12, 0, 27, Some(87)));
    let chosen = compose_choosing(Worn::Swiss, &Status::default(), Look::new(Side::Right, &EN_GB)).0;
    assert_eq!((widest(&dial), widest(&chosen), widest(&rail)), (8, 8, 16));
}

#[test]
fn every_charge_up_and_down() {
    let up = (0..=u8::MAX).map(|p| face(9, 41, 27, Some(p)));
    let down = (0..=u8::MAX).rev().map(|p| face(9, 41, 27, Some(p)));
    let frames: Vec<_> = up.chain([face(9, 41, 27, None)]).chain(down).collect();
    walk("the face", &frames);
}

#[test]
fn through_every_stress_screen() {
    let frames: Vec<_> = Stress::ALL.into_iter().flat_map(|k| (0..40).map(move |step| compose_stress(k, step).0)).collect();
    walk("stress", &frames);
}

#[test]
fn a_box_for_a_missing_character() {
    let glass = |s: &str| {
        let (mut g, mut line) = (Glass::plain(CORAL.base.ground), Line::new());
        line.push_verbatim(s).unwrap();
        let _ = g.place(CLOCK, 143, (Across::Middle(120), CORAL.base), &line, (0..240, 5));
        g
    };
    walk("a box", &[glass("1 2"), glass("1\u{2007}2"), glass("\u{2603}"), glass("1 2")]);
}

#[test]
fn a_wrong_sized_buffer_draws_nothing() {
    let mut fb = [0xA5; 10];
    let glass = face(9, 41, 27, None);
    assert!(!render(&mut fb, &glass) && !repaint(&mut fb, &Scene::of(&glass), None, 0..240));
    assert_eq!(fb, [0xA5; 10]);
}

#[test]
fn strips_cover_what_is_marked_and_nothing_else() {
    let mut seed = 0x2545_F491_u32;
    for _ in 0..2000 {
        let mut marked = [false; W];
        for m in &mut marked {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *m = seed.is_multiple_of(3) || (seed >> 8).is_multiple_of(11);
        }
        for widest in [0, 1, 2, 16, 300] {
            let mut covered = [false; W];
            let mut end = 0;
            for s in strips(&marked, widest) {
                assert!(s.start >= end && s.start < s.end, "{s:?} after {end}");
                assert!(s.end - s.start <= i32::try_from(widest.max(1)).unwrap());
                for x in s.clone() {
                    covered[usize::try_from(x).unwrap()] = true;
                }
                end = s.end;
            }
            assert_eq!(covered, marked);
        }
    }
}

/// The same words lower, or in another ink, are repainted, and so is the ground under fills that
/// are the same on both; a fill that only grew or shrank is repainted only where it did.
#[test]
fn what_differs_by_one_thing_is_repainted() {
    const COLUMNS: (i32, i32) = (60, 160);
    let glass = |paint: Paint, baseline, columns, words| {
        let mut g = Glass::plain(paint.ground);
        g.fill(Fill { columns, rows: (100, 120), colour: CORAL.glances.ground }).unwrap();
        let mut line = Line::new();
        line.push_verbatim(words).unwrap();
        g.place(SMALL, baseline, (Across::Middle(120), paint), &line, (0..240, 5)).unwrap();
        g
    };
    let base = CORAL.base;
    let first = glass(base, 80, COLUMNS, "same");
    let inked = Paint { ink: CORAL.glances.ground, ..base };
    for other in [glass(base, 90, COLUMNS, "same"), glass(inked, 80, COLUMNS, "same"), glass(base.reversed(), 80, COLUMNS, "same"), glass(base, 80, COLUMNS, "other")] {
        walk("one thing", &[first, other, first]);
    }
    for columns in [(60, 150), (70, 160)] {
        let shorter = glass(base, 80, columns, "same");
        walk("a level", &[first, shorter, first]);
        assert_eq!(shorter.changed_columns(Some(&first)).iter().filter(|c| **c).count(), 10, "{columns:?}");
    }
}

#[test]
fn a_glass_is_another_if_any_one_thing_of_a_line_is() {
    let of = |font, baseline, across, paint, words| {
        let (mut g, mut line) = (Glass::plain(CORAL.base.ground), Line::new());
        line.push_verbatim(words).unwrap();
        g.place(font, baseline, (across, paint), &line, (0..240, 5)).unwrap();
        g
    };
    let (middle, base) = (Across::Middle(120), CORAL.base);
    let one = of(SMALL, 120, middle, base, "one");
    assert_eq!(one, of(SMALL, 120, middle, base, "one"));
    for other in [
        of(TITLE, 120, middle, base, "one"),
        of(SMALL, 121, middle, base, "one"),
        of(SMALL, 120, Across::Middle(121), base, "one"),
        of(SMALL, 120, middle, base.reversed(), "one"),
        of(SMALL, 120, middle, base, "two"),
    ] {
        assert_ne!(one, other);
    }
}

#[test]
fn a_glass_holds_so_many_characters_and_no_more() {
    let line = |n| {
        let mut line = Line::new();
        line.push_verbatim(&"i".repeat(n)).unwrap();
        line
    };
    let place = |g: &mut Glass, n| g.place(SMALL, 120, (Across::Middle(120), CORAL.base), &line(n), (0..240, 5)).is_ok();
    let mut g = Glass::plain(CORAL.base.ground);
    for _ in 0..12 {
        assert!(place(&mut g, 20));
    }
    assert!(!place(&mut g, MAX_GLYPHS - 240 + 1) && g.len() == 12);
    assert!(place(&mut g, MAX_GLYPHS - 240));
    assert!(!place(&mut g, 1) && g.len() == 13);
}

#[test]
fn the_stress_of_pages_goes_round_the_face_the_battery_and_about() {
    for (step, says) in [(0, "34"), (1, "bat"), (2, "0.2.0"), (3, "34")] {
        let (glass, _) = compose_stress(Stress::Pages, step);
        assert!(glass.lines().any(|l| l.text().contains(says)), "{step}: {glass:?}");
    }
}

#[test]
fn each_step_of_the_stress_changes_what_it_draws() {
    let says = |kind, step| compose_stress(kind, step).0.lines().map(|l| l.text().to_owned()).collect::<Vec<_>>();
    let starts = |step| says(Stress::Full, step).iter().map(|l| l.chars().next().unwrap()).collect::<String>();
    assert_eq!(says(Stress::Churn, 12), ["2222 mV", "22:22", "222 %"]);
    assert_eq!(says(Stress::Edge, 1).iter().map(|l| l.chars().next().unwrap()).collect::<String>(), "BIOUY");
    assert_eq!(says(Stress::Full, 2), ["888888", "8888"]);
    assert_eq!((starts(1).as_str(), starts(3).as_str()), ("BGLQV0", "DINSX2"));
}
