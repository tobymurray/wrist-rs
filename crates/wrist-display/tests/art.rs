//! What is drawn from numbers: in parts as whole, and nowhere but where it says it is.

use std::ops::Range;

use inscribed_disc::Abgr2222;
use wrist_display::glass::art::{Art, Dial, Sky, Trace};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::workout::route::{Route, Sketch, HIGH, WIDE};

const W: i32 = WIDTH.cast_signed();
const H: i32 = HEIGHT.cast_signed();
/// No colour drawn is this one.
const BARE: u8 = 0;

fn sketch(turns: f64) -> Sketch {
    let mut route = Route::default();
    for s in 0..400_i32 {
        let turn = f64::from(s) / 400.0 * turns;
        #[allow(clippy::cast_possible_truncation, reason = "a few hundred metres")]
        route.record((450_000_000 + (turn.sin() * 5e4) as i32, -750_000_000 + ((turn * 0.7).cos() * 7e4) as i32));
    }
    route.sketch()
}

fn trace(turns: f64) -> Art {
    Art::Trace(Trace { sketch: sketch(turns), at: (20, 42), colour: Scheme::ALL[0].base.ink })
}

fn sky(minute: u16, top: i32) -> Art {
    let s = Scheme::ALL[0];
    Art::Sky(Sky { minute, horizon: 96, top, paint: s.base, sun: s.face.ground })
}

fn dial(minute: Option<u16>, top: i32) -> Art {
    let s = Scheme::ALL[0];
    Art::Dial(Dial { minute, top, paint: s.base, hub: s.face.ground })
}

fn arts() -> Vec<Art> {
    let mut all = vec![trace(9.0), trace(0.8), trace(2.5), dial(None, 0)];
    for top in [0, 37] {
        all.extend((0..24 * 60).step_by(67).map(|m| sky(m, top)));
        all.extend((0..12 * 60).step_by(47).map(|m| dial(Some(m), top)));
    }
    all
}

fn drawn(art: &Art, parts: &[(Range<i32>, Range<i32>)]) -> Vec<u8> {
    let mut fb = vec![BARE; (WIDTH * HEIGHT) as usize];
    for (columns, rows) in parts {
        art.draw(&mut fb, rows, columns);
    }
    fb
}

fn whole(art: &Art) -> Vec<u8> {
    drawn(art, &[(0..W, 0..H)])
}

fn at(fb: &[u8], x: i32, y: i32) -> u8 {
    fb[usize::try_from(y * W + x).unwrap()]
}

/// The columns and rows on which `a` and `b` differ.
fn differ(a: &[u8], b: &[u8]) -> Vec<(i32, i32)> {
    (0..H).flat_map(|y| (0..W).map(move |x| (x, y))).filter(|&(x, y)| at(a, x, y) != at(b, x, y)).collect()
}

fn within((columns, rows): &(Range<i32>, Range<i32>), (x, y): (i32, i32)) -> bool {
    columns.contains(&x) && rows.contains(&y)
}

#[test]
fn drawn_in_parts_it_is_what_it_is_whole() {
    for art in arts() {
        let all = whole(&art);
        assert!(all.iter().any(|&c| c != BARE), "{art:?}");
        for (wide, high) in [(16_i32, H), (W, 7), (13, 29)] {
            let columns = || (0..W).step_by(usize::try_from(wide).unwrap()).map(move |x| x..(x + wide).min(W));
            let parts: Vec<_> = (0..H).step_by(usize::try_from(high).unwrap()).flat_map(|y| columns().map(move |c| (c, y..(y + high).min(H)))).collect();
            assert!(drawn(&art, &parts) == all, "{wide}x{high} of {art:?}");
        }
        // One part alone draws only there.
        let part = (70..131, 50..90);
        let some = drawn(&art, std::slice::from_ref(&part));
        for y in 0..H {
            for x in 0..W {
                let want = if within(&part, (x, y)) { at(&all, x, y) } else { BARE };
                assert_eq!(at(&some, x, y), want, "{x},{y} of {art:?}");
            }
        }
    }
}

#[test]
fn it_is_drawn_only_where_it_says() {
    for art in arts() {
        let covered = art.covered();
        let ink = differ(&whole(&art), &vec![BARE; (WIDTH * HEIGHT) as usize]);
        assert!(ink.iter().all(|&p| within(&covered, p)), "{covered:?} of {art:?}");
    }
    // And a route's box is no larger than its picture and the line's width.
    let Art::Trace(t) = trace(9.0) else { unreachable!() };
    let (columns, rows) = Art::Trace(t).covered();
    assert!(columns.len() <= usize::from(WIDE) + 16 && rows.len() <= usize::from(HIGH) + 16, "{columns:?} {rows:?}");
}

/// What a frame redraws after a minute holds every pixel that changed, and for a sky little more.
#[test]
fn what_moved_holds_all_that_changed() {
    for minute in 0..24 * 60 - 1 {
        for (make, top) in [(sky as fn(u16, i32) -> Art, 0), (sky, 37), (|m, top| dial(Some(m), top), 0)] {
            if minute >= 12 * 60 && matches!(make(minute, top), Art::Dial(_)) {
                continue;
            }
            let (a, b) = (make(minute, top), make(minute + 1, top));
            let boxes = b.moved(&a);
            for p in differ(&whole(&a), &whole(&b)) {
                assert!(boxes.iter().any(|m| within(m, p)), "{minute}: {p:?} is outside {boxes:?}");
            }
            if let Art::Sky(_) = a {
                assert!(boxes.iter().all(|(c, r)| c.len() <= 42 && r.len() <= 42), "{boxes:?}");
            }
        }
    }
    let other = Art::Dial(Dial { minute: Some(9), top: 0, paint: Scheme::ALL[0].white().base, hub: Abgr2222(255) });
    assert_eq!(other.moved(&dial(Some(9), 0))[0], other.covered(), "another ground is all of it");
}

fn middle(points: &[(i32, i32)]) -> (i32, i32) {
    let n = i32::try_from(points.len()).unwrap();
    (points.iter().map(|p| p.0).sum::<i32>() / n, points.iter().map(|p| p.1).sum::<i32>() / n)
}

/// The sun rises on the left, is highest half way through its day, and sets on the right.
#[test]
fn the_sun_goes_over_from_left_to_right() {
    let sun = Scheme::ALL[0].face.ground.0;
    let of = |minute| {
        let fb = whole(&sky(minute, 0));
        let points: Vec<_> = differ(&fb, &vec![BARE; fb.len()]).into_iter().filter(|&(x, y)| at(&fb, x, y) == sun).collect();
        (!points.is_empty()).then(|| (middle(&points), points.len()))
    };
    assert_eq!((of(5 * 60 + 59), of(20 * 60), of(0)), (None, None, None), "the moon's hours");
    let (((left, low), part), ((over, high), full), ((right, down), _)) = (of(6 * 60).unwrap(), of(13 * 60).unwrap(), of(20 * 60 - 1).unwrap());
    assert!((28..=32).contains(&left) && (118..=121).contains(&over) && (207..=211).contains(&right), "{left} {over} {right}");
    assert!((33..=35).contains(&high) && low > 85 && down > 85, "{low} {high} {down}");
    assert!((480..=560).contains(&full) && part * 3 < full * 2, "half of it is under the horizon: {part} of {full}");
    assert!(of(9 * 60).unwrap().0 .0 < of(10 * 60).unwrap().0 .0);
}

/// Each hand is where a clock's is, and the ground around it keeps it off the ticks.
#[test]
fn the_hands_tell_the_time() {
    let ink = Scheme::ALL[0].base.ink.0;
    let reads = |minute, r: f64, angle: f64| {
        let fb = whole(&dial(Some(minute), 0));
        let turn = angle.to_radians();
        #[allow(clippy::cast_possible_truncation, reason = "on the glass")]
        let (x, y) = ((119.5 + r * turn.sin()).round() as i32, (119.5 - r * turn.cos()).round() as i32);
        at(&fb, x, y) == ink
    };
    for minute in (0..720).step_by(13) {
        let (hour_hand, minute_hand) = (f64::from(minute) / 2.0, f64::from(minute % 60) * 6.0);
        let apart = (minute_hand - hour_hand).rem_euclid(360.0);
        // The minute hand is over the hour's.
        assert!(!(14.0..346.0).contains(&apart) || reads(minute, 40.0, hour_hand) && reads(minute, 59.0, hour_hand), "{minute}");
        assert!(reads(minute, 80.0, minute_hand) && reads(minute, 97.0, minute_hand), "{minute}");
        assert!(!reads(minute, 80.0, minute_hand + 8.0) && !reads(minute, 80.0, minute_hand + 180.0), "{minute}: no tail");
        assert!(!reads(minute, 30.0, hour_hand + 180.0) || (minute_hand - hour_hand).abs() > 160.0, "{minute}: no tail");
        // The hour hand ends short of where the minute's goes on.
        assert!(!(10.0..350.0).contains(&apart) || !reads(minute, 80.0, hour_hand), "{minute}");
    }
    for tick in 0..60 {
        assert!(reads(0, 112.0, f64::from(tick) * 6.0) && !reads(0, 112.0, f64::from(tick) * 6.0 + 3.0), "{tick}");
        assert_eq!(reads(1, 95.0, f64::from(tick) * 6.0), tick % 5 == 0 || tick == 1, "{tick}");
    }
}

/// Words go where neither hand is.
#[test]
fn a_dial_has_two_places_clear_of_its_hands() {
    for minute in 0..720 {
        let d = Dial { minute: Some(minute), top: 0, paint: Scheme::ALL[0].base, hub: Abgr2222(255) };
        let (first, second) = (d.clear_of_the_hands(None), d.clear_of_the_hands(Some(d.clear_of_the_hands(None))));
        assert_ne!(first, second);
        let fb = whole(&Art::Dial(d));
        // The bell's room at both, and a day's at the first.
        for ((x, y), wide) in [(first, 28), (second, 11)] {
            for (dx, dy) in (-wide..=wide).flat_map(|dx| (-7..=7).map(move |dy| (dx, dy))) {
                assert!([BARE, d.paint.ground.0].contains(&at(&fb, x + dx, y + dy)), "{minute}: {first:?} {second:?}");
            }
        }
    }
    let day = |h: u16, m: u16| Dial { minute: Some(h * 60 + m), top: 0, paint: Scheme::ALL[0].base, hub: Abgr2222(255) }.clear_of_the_hands(None);
    assert_eq!((day(10, 10), day(4, 27), day(12, 0)), ((120, 176), (120, 64), (120, 176)));
    let noon = Dial { minute: Some(0), top: 0, paint: Scheme::ALL[0].base, hub: Abgr2222(255) };
    assert_eq!(noon.clear_of_the_hands(Some((120, 176))), (170, 120), "the first of two as good");
}

/// Under a notice the sun is still whole, and the moon goes the same way at night.
#[test]
fn a_notice_covers_neither_the_sun_nor_the_moon() {
    let s = Scheme::ALL[0];
    let sized = |minute, top, colour: u8| {
        let fb = whole(&sky(minute, top));
        let points: Vec<_> = differ(&fb, &vec![BARE; fb.len()]).into_iter().filter(|&(x, y)| at(&fb, x, y) == colour).collect();
        (points.len(), points.iter().map(|p| p.1).min().unwrap(), middle(&points).0)
    };
    let sun = s.face.ground.0;
    let (all, under) = (sized(13 * 60, 0, sun), sized(13 * 60, 37, sun));
    assert_eq!((all.0, all.2), (under.0, under.2));
    assert!(under.1 > 37 && under.1 < 45 && all.1 < 25, "{all:?} {under:?}");
    // Half way through the night, at one, the moon is in the middle.
    let ink = |minute| whole(&sky(minute, 0));
    let near = |minute, x: i32| (x - 9..x + 9).flat_map(|x| (20..52).map(move |y| (x, y))).filter(|&(x, y)| at(&ink(minute), x, y) == s.base.ink.0).count();
    assert!(near(60, 117) > 90 && near(60, 160) < 20, "{} {}", near(60, 117), near(60, 160));
    let low = |minute, xs: Range<i32>| xs.flat_map(|x| (70..96).map(move |y| (x, y))).filter(|&(x, y)| at(&ink(minute), x, y) == s.base.ink.0).count();
    assert!(low(20 * 60 + 20, 18..50) > low(20 * 60 + 20, 190..222) + 60);
    assert!(low(5 * 60 + 40, 190..222) > low(5 * 60 + 40, 18..50) + 60);
}

/// The pictures judged by eye are still those: a change to one is looked at, then its number here.
#[test]
fn the_pictures_are_as_they_were_judged() {
    // FNV-1a.
    let sum = |art: &Art| whole(art).iter().fold(0x811C_9DC5_u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    let all = [trace(2.5), sky(9 * 60 + 5, 0), sky(16 * 60 + 27, 37), sky(23 * 60, 0), sky(2 * 60, 37), dial(None, 0), dial(Some(10 * 60 + 10), 0), dial(Some(4 * 60 + 27), 37), dial(Some(6 * 60 + 33), 0)];
    assert_eq!(all.each_ref().map(sum), [0xF0F6_1A42, 0x7520_E4B5, 0x0AAF_CC7B, 0xB07D_E568, 0x93F4_8FE1, 0x1F07_21BD, 0xA944_C8AB, 0x41C3_9543, 0x4D84_3715]);
}

#[test]
fn a_minute_moves_only_the_hands() {
    let (a, b) = (dial(Some(6 * 60 + 1), 0), dial(Some(6 * 60 + 2), 0));
    assert!(b.moved(&a).iter().all(|(columns, _)| columns.len() < 60), "{:?}", b.moved(&a));
}
