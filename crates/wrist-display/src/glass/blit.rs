//! A glyph's pixels written straight into the frame: what `Face::draw` puts through a round
//! `Surface`, without a call per pixel.

use core::ops::Range;

use incised_text::{Face, Node};
use inscribed_disc::geometry::is_lit;
use inscribed_disc::Abgr2222;

use crate::glass::art::Trace;
use crate::glass::{HEIGHT, WIDTH};

#[allow(clippy::cast_possible_wrap)]
const W: i32 = WIDTH as i32;
#[allow(clippy::cast_possible_wrap)]
const H: i32 = HEIGHT as i32;

/// Each row's first lit column; the row is lit from there to its mirror image.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
static LIT: [u8; HEIGHT as usize] = {
    let mut lit = [0u8; HEIGHT as usize];
    let mut y = 0;
    while y < H {
        let mut x = 0;
        while x < W / 2 && !is_lit(x, y, W, H) {
            x += 1;
        }
        lit[y as usize] = x as u8;
        y += 1;
    }
    lit
};

/// `colour` on the glass within `rows` and `columns`, and black past its round edge; `fb` is
/// `WIDTH * HEIGHT` bytes.
#[allow(clippy::cast_sign_loss)]
pub fn fill(fb: &mut [u8], rows: Range<i32>, columns: Range<i32>, colour: u8) {
    let (x0, x1) = (columns.start.clamp(0, W), columns.end.clamp(0, W));
    for y in rows.start.clamp(0, H)..rows.end.clamp(0, H) {
        let lit = i32::from(LIT[y as usize]);
        let (from, to) = (x0.max(lit), x1.min(W - lit));
        let Some(row) = fb.get_mut((y * W) as usize..((y + 1) * W) as usize) else { return };
        for (columns, colour) in [(x0..x1, Abgr2222::BLACK.0), (from..to, colour)] {
            if let Some(columns) = row.get_mut(columns.start as usize..columns.end as usize) {
                columns.fill(colour);
            }
        }
    }
}

/// Draws `node` of `face` with its ink's top-left at (`x0`, `y0`), only in `columns`, coverage
/// levels 1 to 3 as `ramp`; `fb` is `WIDTH * HEIGHT` bytes.
#[allow(clippy::cast_sign_loss)]
pub fn node(fb: &mut [u8], face: &Face, node: &Node, (x0, y0): (i32, i32), ramp: [u8; 3], columns: &Range<i32>) {
    let ramp = [0, ramp[0], ramp[1], ramp[2]];
    let (w, h) = (i32::from(node.w), i32::from(node.h));
    let first = (columns.start.max(0) - x0).max(0);
    let last = (columns.end.min(W) - x0).min(w);
    let base = node.off as usize * 4;
    for row in (-y0).max(0)..(H - y0).min(h) {
        let y = y0 + row;
        let lit = i32::from(LIT[y as usize]);
        let from = first.max(lit - x0);
        let to = last.min(W - lit - x0);
        if from >= to {
            continue;
        }
        let out = &mut fb[(y * W + x0 + from) as usize..(y * W + x0 + to) as usize];
        let start = base + (row * w + from) as usize;
        let Some(bytes) = face.data.get(start / 4..=(start + out.len() - 1) / 4) else { continue };
        let mut px = out.iter_mut();
        let mut skip = start % 4;
        for &byte in bytes {
            let mut levels = byte >> (2 * skip);
            let n = 4 - skip;
            skip = 0;
            if levels == 0 {
                px.nth(n - 1);
                continue;
            }
            for p in px.by_ref().take(n) {
                let level = levels & 3;
                levels >>= 2;
                if level != 0 {
                    *p = ramp[usize::from(level)];
                }
            }
        }
    }
}

/// A route's line is this wide.
const LINE: i32 = 4;
/// From the middle of the mark on its latest position to its edge.
const HERE: i32 = 7;

/// The columns and rows a trace can draw on.
pub fn covered(t: &Trace) -> (Range<i32>, Range<i32>) {
    let points = || t.sketch.points().iter().map(|&(x, y)| (t.at.0 + i32::from(x), t.at.1 + i32::from(y)));
    let span = |of: fn((i32, i32)) -> i32| match (points().map(of).min(), points().map(of).max()) {
        (Some(from), Some(to)) => from - HERE..to + HERE + 1,
        _ => 0..0,
    };
    (span(|p| p.0), span(|p| p.1))
}

/// The part of a trace on `rows` and `columns`: its line, and a disc where it has come to.
pub fn trace(fb: &mut [u8], t: &Trace, rows: &Range<i32>, columns: &Range<i32>) {
    let colour = t.colour.0;
    let place = |&(x, y): &(u8, u8)| (t.at.0 + i32::from(x), t.at.1 + i32::from(y));
    let points = t.sketch.points();
    for (from, to) in t.sketch.lines() {
        let ((x0, y0), (x1, y1)) = (place(&from), place(&to));
        if beyond(y0, y1, rows) || beyond(x0, x1, columns) {
            continue;
        }
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for s in 0..=steps {
            let along = |from: i32, to: i32| from + ((to - from) * s * 2 + (to - from).signum() * steps) / (steps * 2);
            let (x, y) = (along(x0, x1) - LINE / 2, along(y0, y1) - LINE / 2);
            for y in y.max(rows.start)..(y + LINE).min(rows.end) {
                dash(fb, y, x..x + LINE, columns, colour);
            }
        }
    }
    let Some((x, y)) = points.last().map(place) else { return };
    for dy in (-HERE).max(rows.start - y)..(HERE + 1).min(rows.end - y) {
        let half = (0..=HERE).rev().find(|dx| dx * dx + dy * dy <= HERE * HERE + HERE).unwrap_or(0);
        dash(fb, y + dy, x - half..x + half + 1, columns, colour);
    }
}

/// A line from `a` to `b` is nowhere near `part`, so need not be walked.
fn beyond(a: i32, b: i32, part: &Range<i32>) -> bool {
    a.max(b) + LINE < part.start || a.min(b) - LINE > part.end
}

/// The pixels of row `y` on `columns` that are lit, and which columns those are; `fb` is
/// `WIDTH * HEIGHT` bytes.
#[allow(clippy::cast_sign_loss, reason = "clipped to the glass")]
pub fn row(fb: &mut [u8], y: i32, columns: Range<i32>) -> (&mut [u8], Range<i32>) {
    let Some(&lit) = usize::try_from(y).ok().and_then(|y| LIT.get(y)) else { return (&mut [], 0..0) };
    let lit = i32::from(lit);
    let (from, to) = (columns.start.max(lit), columns.end.min(W - lit));
    if from >= to {
        return (&mut [], 0..0);
    }
    (fb.get_mut((y * W + from) as usize..(y * W + to) as usize).unwrap_or_default(), from..to)
}

/// `across` of row `y`, where it is lit and in `columns`.
fn dash(fb: &mut [u8], y: i32, across: Range<i32>, columns: &Range<i32>, colour: u8) {
    let (out, _) = row(fb, y, across.start.max(columns.start)..across.end.min(columns.end));
    out.fill(colour);
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use embedded_graphics::draw_target::DrawTargetExt;
    use embedded_graphics::prelude::{Point, Size};
    use embedded_graphics::primitives::Rectangle;
    use incised_text::{Face, Ink, Style};
    use inscribed_disc::{Abgr2222, Surface};

    use inscribed_disc::geometry::{is_lit, lit_start};

    use wrist_logic::workout::route::Route;

    use super::{covered, trace, Range, H, LIT, W};
    use crate::glass::{HEIGHT, WIDTH};
    use crate::glass::sheet::FONTS;
    use crate::glass::art::Trace;

    fn faces() -> impl Iterator<Item = &'static Face> {
        FONTS.iter().flat_map(|font| [font.face, font.figures])
    }

    #[test]
    fn the_lit_rows_are_the_disc() {
        for y in 0..H {
            let lit = i32::from(LIT[usize::try_from(y).unwrap()]);
            assert_eq!(lit, lit_start(y, W, H).min(W / 2), "row {y}");
            for x in 0..W {
                assert_eq!((lit..W - lit).contains(&x), is_lit(x, y, W, H), "{x},{y}");
            }
        }
    }

    #[test]
    fn every_glyph_lands_where_incised_text_draws_it() {
        let ink = Abgr2222::from_levels(3, 2, 1);
        let ramp = [1, 2, 3].map(|level| ink.shade(Abgr2222::BLACK, level).0);
        let style = Style::left(ink, Abgr2222::BLACK);
        for face in faces() {
            for n in face.nodes {
                let Some(c) = char::from_u32(u32::from(n.cp)) else { continue };
                let mut text = [0u8; 4];
                let text = c.encode_utf8(&mut text);
                for x in [-40, -3, 0, 5, 101, 196, 230, 239, 250] {
                    for baseline in [-5, 0, 20, 64, 140, 222, 239, 260] {
                        let x0 = x + i32::from(n.left);
                        for columns in [0..W, x0 + 1..x0 + 4, 119..121, -9..3] {
                            let mut want = vec![0x55u8; usize::try_from(W * H).unwrap()];
                            let mut got = want.clone();
                            let width = u32::try_from(columns.end - columns.start).unwrap_or(0);
                            let area = Rectangle::new(Point::new(columns.start, 0), Size::new(width, HEIGHT));
                            let mut surface = Surface::<Abgr2222>::round(&mut want, WIDTH, HEIGHT).unwrap();
                            let _ = face.draw(&mut surface.clipped(&area), text, x, baseline, style);
                            super::node(&mut got, face, n, (x0, baseline - i32::from(n.top)), ramp, &columns);
                            assert!(got == want, "{} px {c:?} at {x},{baseline} in {columns:?}", face.px);
                        }
                    }
                }
            }
        }
    }

    fn drawn(t: &Trace, parts: &[(Range<i32>, Range<i32>)]) -> Vec<u8> {
        let mut fb = vec![0; (WIDTH * HEIGHT) as usize];
        for (columns, rows) in parts {
            trace(&mut fb, t, rows, columns);
        }
        fb
    }

    fn at(fb: &[u8], x: i32, y: i32) -> bool {
        fb[usize::try_from(y * W + x).unwrap()] != 0
    }

    /// East and north, back round the corner, and south: no line cuts the corner.
    #[test]
    fn a_way_back_over_old_ground_draws_nothing_new() {
        let mut route = Route::default();
        let out = (0..=200).map(|m| (m, 0)).chain((1..=200).map(|m| (200, m)));
        let back = (0..200).rev().map(|m| (200, m)).chain((100..200).rev().map(|m| (m, 0)));
        for (east, north) in out.chain(back).chain((1..=60).map(|m| (100, -m))) {
            route.record((450_000_000 + north * 90, -750_000_000 + east * 127));
        }
        let t = Trace { sketch: route.sketch(), at: (20, 42), colour: Abgr2222(0xFF) };
        let fb = drawn(&t, &[(0..W, 0..W)]);
        let inked = |east: i32, north: i32| at(&fb, 20 + 24 + east / 2, 42 + 100 - north / 2);
        assert!([(60, 0), (150, 0), (200, 100), (100, -40)].into_iter().all(|(e, n)| inked(e, n)));
        assert!(!inked(150, 100) && !inked(170, 60));
    }

    /// The line is [`LINE`] wide through every point it was given, and ends in a disc.
    #[test]
    fn a_route_is_its_line_and_where_it_has_come_to() {
        let line = |points: &[(i32, i32)]| {
            let mut route = Route::default();
            for &(east, north) in points {
                route.record((450_000_000 + north * 100, -750_000_000 + east * 141));
            }
            Trace { sketch: route.sketch(), at: (20, 42), colour: Abgr2222(0xFF) }
        };
        for points in [&[(0, 0), (400, 0), (400, 300), (0, 300)][..], &[(0, 0), (0, 500), (90, 400)], &[(0, 0), (300, 500), (600, 0), (350, 40)]] {
            let t = line(points);
            let fb = drawn(&t, &[(0..W, 0..W)]);
            // In strips, a corner and its neighbours, it is the same.
            for (wide, high) in [(16_u16, 240_u16), (240, 7), (13, 29)] {
                let parts: Vec<_> = (0..W).step_by(high.into()).flat_map(|y| (0..W).step_by(wide.into()).map(move |x| (x..(x + i32::from(wide)).min(W), y..(y + i32::from(high)).min(W)))).collect();
                assert!(drawn(&t, &parts) == fb, "{wide}x{high}");
            }
            let (columns, rows) = covered(&t);
            assert!((0..W).flat_map(|y| (0..W).map(move |x| (x, y))).all(|(x, y)| !at(&fb, x, y) || columns.contains(&x) && rows.contains(&y)));
            let places: Vec<_> = t.sketch.points().iter().map(|&(x, y)| (20 + i32::from(x), 42 + i32::from(y))).collect();
            let (across, down): (Vec<i32>, Vec<i32>) = places.iter().copied().unzip();
            let span = |of: &[i32]| of.iter().min().unwrap() - 7..of.iter().max().unwrap() + 8;
            assert_eq!((columns, rows), (span(&across), span(&down)));
            let (hx, hy) = *places.last().unwrap();
            // One part alone draws only there, across the disc's middle too.
            for (columns, rows) in [(70..131, 50..90), (hx - 3..hx + 20, hy - 2..hy + 20)] {
                let some = drawn(&t, &[(columns.clone(), rows.clone())]);
                assert!((0..W).flat_map(|y| (0..W).map(move |x| (x, y))).all(|(x, y)| at(&some, x, y) == (at(&fb, x, y) && columns.contains(&x) && rows.contains(&y))));
            }
            // Every pixel's distance to the nearest segment says whether it is inked, but near the edge.
            let lit = |&(x, y): &(i32, i32)| f64::from(2 * x - 239).hypot(f64::from(2 * y - 239)) < 236.0;
            for (x, y) in (0..W).flat_map(|y| (0..W).map(move |x| (x, y))).filter(lit) {
                let near = places.windows(2).map(|p| to_segment((x, y), p[0], p[1])).fold(f64::MAX, f64::min);
                let from_here = f64::from(x - hx).hypot(f64::from(y - hy));
                let inked = at(&fb, x, y);
                assert!(inked || near > 1.0 && from_here > 7.4, "{x},{y} is {near:.1} off the line and {from_here:.1} from its end");
                assert!(!inked || near < 3.7 || from_here < 7.6, "{x},{y} is {near:.1} off the line and {from_here:.1} from its end");
            }
        }
        // Along a side it is exactly as wide.
        let t = line(&[(0, 0), (400, 0), (400, 300)]);
        let (fb, (x0, y0)) = (drawn(&t, &[(0..W, 0..W)]), t.sketch.points()[0]);
        let x = 20 + i32::from(x0) + 30;
        assert_eq!((0..W).filter(|&y| at(&fb, x, y)).collect::<Vec<_>>(), (-2..2).map(|d| 42 + i32::from(y0) + d).collect::<Vec<_>>());
    }

    #[test]
    fn a_route_is_not_drawn_past_the_glass() {
        let mut route = Route::default();
        for (east, north) in [(0, 0), (500, 0), (500, 500), (0, 500)] {
            route.record((450_000_000 + north * 100, -750_000_000 + east * 141));
        }
        for at in [(-60, -60), (160, -60), (-60, 160), (160, 160)] {
            let fb = drawn(&Trace { sketch: route.sketch(), at, colour: Abgr2222(0xFF) }, &[(0..W, 0..W)]);
            let inked = |x: i32, y: i32| fb[usize::try_from(y * W + x).unwrap()] != 0;
            assert!((0..W).flat_map(|y| (0..W).map(move |x| (x, y))).any(|(x, y)| inked(x, y)), "{at:?}");
            assert!((0..W).flat_map(|y| (0..W).map(move |x| (x, y))).all(|(x, y)| !inked(x, y) || is_lit(x, y, W, H)), "{at:?}");
        }
    }

    fn to_segment((x, y): (i32, i32), a: (i32, i32), b: (i32, i32)) -> f64 {
        let of = |v: i32| f64::from(v);
        let (dx, dy, px, py) = (of(b.0 - a.0), of(b.1 - a.1), of(x - a.0), of(y - a.1));
        let along = ((px * dx + py * dy) / (dx * dx + dy * dy).max(1.0)).clamp(0.0, 1.0);
        (px - along * dx).hypot(py - along * dy)
    }
}
