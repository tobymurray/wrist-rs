use wrist_logic::power::ChargeNow;
use wrist_display::glass::face::compose_face;
use wrist_logic::tuning::Worn;
use wrist_display::glass::system::compose_about;
use wrist_display::glass::pages::{compose_battery, render, About, Clock, Date, Status, EN_GB};
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::sheet::{Look, Side, CLOCK, TITLE};
use wrist_display::glass::text::{Across, Glass, Line};
use wrist_display::glass::{HEIGHT, WIDTH};

const W: usize = WIDTH as usize;
const H: usize = HEIGHT as usize;
const LOOK: Look = Look::new(Side::Right, &EN_GB);

fn glass(h: u8, m: u8, day: u8, soc_pct: Option<u8>) -> Glass {
    let status = Status {
        clock: Some(Clock { h, m, s: 0 }),
        date: Some(Date { year: 2026, month: 9, day }),
        soc_pct,
        ..Status::default()
    };
    compose_face(Worn::Rail, &status, LOOK).0
}

fn pixels(g: &Glass) -> Vec<u8> {
    let mut fb = vec![0u8; W * H];
    assert!(render(&mut fb, g));
    fb
}

fn marked_columns(before: Option<&Glass>, after: &Glass) -> Vec<usize> {
    let changed = after.changed_columns(before);
    (0..W).filter(|&x| changed[x]).collect()
}

/// What the panel holds after `before` is replaced by `after` in the marked columns only.
fn partial_redraw(before: &Glass, after: &Glass) -> Vec<u8> {
    let mut panel = pixels(before);
    let fresh = pixels(after);
    for x in marked_columns(Some(before), after) {
        for y in 0..H {
            panel[y * W + x] = fresh[y * W + x];
        }
    }
    panel
}

#[test]
fn a_partial_redraw_is_the_full_redraw() {
    let mut frames = Vec::new();
    for (h, m) in (0..24).flat_map(|h| (0..60).map(move |m| (h, m))) {
        frames.push(glass(h, m, 29, Some(100)));
    }
    frames.push(glass(0, 0, 30, Some(100)));
    frames.extend((0..=u8::MAX).map(|pct| glass(23, 59, 30, Some(pct))));
    frames.push(glass(23, 59, 30, None));
    frames.push(compose_face(Worn::Rail, &Status::default(), LOOK).0);
    frames.push(compose_battery(ChargeNow::of(87), Some(false), Some((2, 3)), Look::new(Side::Right, &EN_GB)).0);
    frames.push(compose_battery(ChargeNow::of(100), Some(true), Some((2, 3)), Look::new(Side::Left, &EN_GB)).0);
    frames.push(compose_about(&About { version: "0.2.0", build: "5784ec72019b-dirty", crc: None }, LOOK).0);
    frames.push(compose_about(&About { version: "0.2.0", build: "5784ec72019b", crc: None }, LOOK).0);
    frames.push(glass(9, 41, 30, Some(55)));
    frames.extend(Stress::ALL.into_iter().flat_map(|k| (0..12).map(move |step| compose_stress(k, step).0)));
    for pair in frames.windows(2) {
        assert!(partial_redraw(&pair[0], &pair[1]) == pixels(&pair[1]), "{:?} -> {:?}", pair[0], pair[1]);
    }
}

/// The ink columns, before and after, of the characters that changed.
fn turned_columns(before: &Glass, after: &Glass) -> Vec<usize> {
    let lines = before.lines().zip(after.lines());
    let turned = lines.flat_map(|(a, b)| a.glyphs().zip(b.glyphs())).filter(|(o, n)| o.ch != n.ch || o.ink != n.ink).flat_map(|(o, n)| [o.ink, n.ink]);
    let mut columns: Vec<usize> = turned.flat_map(|(l, r)| l..r).map(|x| usize::try_from(x).unwrap()).collect();
    columns.sort_unstable();
    columns.dedup();
    columns
}

#[test]
fn a_minute_marks_only_the_digits_that_turned() {
    let minutes: Vec<_> = (0..24).flat_map(|h| (0..60).map(move |m| (h, m))).collect();
    for (&(h0, m0), &(h1, m1)) in minutes.iter().zip(minutes.iter().cycle().skip(1)) {
        let (a, b) = (glass(h0, m0, 20, Some(100)), glass(h1, m1, 20, Some(100)));
        assert_eq!(marked_columns(Some(&a), &b), turned_columns(&a, &b), "{h0}:{m0} -> {h1}:{m1}");
    }
}

#[test]
fn an_unchanged_face_marks_nothing() {
    let g = glass(16, 27, 20, Some(100));
    assert_eq!(marked_columns(Some(&g), &g), Vec::<usize>::new());
}

#[test]
fn without_a_previous_glass_every_column_is_marked() {
    assert_eq!(marked_columns(None, &glass(16, 27, 20, Some(100))).len(), W);
}

#[test]
fn a_character_drawn_as_a_box_is_redrawn_where_it_is() {
    for font in [TITLE, CLOCK] {
        let glass = |s: &str| {
            let (mut g, mut line) = (Glass::plain(LOOK.scheme.base.ground), Line::new());
            line.push_verbatim(s).unwrap();
            let _ = g.place(font, 143, (Across::Middle(120), LOOK.scheme.base), &line, (0..240, 5));
            g
        };
        let (a, b) = (glass("1 2"), glass("1\u{2007}2"));
        assert!(partial_redraw(&a, &b) == pixels(&b), "{a:?} -> {b:?}");
        assert!(partial_redraw(&b, &a) == pixels(&a), "{b:?} -> {a:?}");
    }
}

#[test]
fn weekdays() {
    let wd = |year, month, day| Date { year, month, day }.weekday();
    assert_eq!(wd(2026, 10, 17), 5);
    assert_eq!(wd(2000, 1, 1), 5);
    assert_eq!(wd(2024, 2, 29), 3);
    assert_eq!(wd(1970, 1, 1), 3);
}
