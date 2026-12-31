//! The layout's rules, for any screen drawn on a [`Sheet`](wrist_display::glass::sheet::Sheet).

use std::collections::BTreeSet;

use wrist_display::glass::pages::{render, repaint};
use wrist_display::glass::scene::Scene;
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::icons::Icon;
use wrist_display::glass::sheet::{Look, Side, EDGE, LED, MARGIN, SMALL, STRIP};
use wrist_display::glass::text::{strips, Across, Fill, Glass, Placed};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_display::l10n::Locale;

const W: i32 = WIDTH.cast_signed();
pub const SIDES: [Side; 2] = [Side::Right, Side::Left];

type Boxed = (std::ops::Range<i32>, std::ops::Range<i32>);

/// The columns and rows a line's ink takes.
pub fn ink(l: &Placed) -> Option<Boxed> {
    let columns = l.glyphs().map(|g| g.ink).filter(|(a, b)| a < b).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
    Some((columns.0..columns.1, l.ink_rows()))
}

fn apart(a: &std::ops::Range<i32>, b: &std::ops::Range<i32>) -> bool {
    a.end <= b.start || b.end <= a.start
}

fn fills(g: &Glass) -> impl DoubleEndedIterator<Item = Fill> + '_ {
    g.fills().iter().flatten().copied()
}

/// Every rule that can be measured, of one screen.
pub fn check(what: &str, g: &Glass, look: Look) {
    let strip = if look.side == Side::Right { W - STRIP..W } else { 0..STRIP };
    let axis = if look.side == Side::Right { 208 } else { 32 };
    let edge = if look.side == Side::Right { strip.start - EDGE } else { strip.end + EDGE };
    let under = g.ground();
    let arrow = g.lines().find(|l| l.text().starts_with(Icon::Under.char())).map(Placed::ink_rows);
    let mut boxes: Vec<(String, Boxed)> = Vec::new();
    for l in g.lines() {
        let what = format!("{what}: {:?}", l.text());
        let (columns, rows) = ink(l).unwrap_or_else(|| panic!("{what} is blank"));
        for (x, y) in [(columns.start, rows.start), (columns.end, rows.start), (columns.start, rows.end), (columns.end, rows.end)] {
            let from_middle = (f64::from(x - 120)).hypot(f64::from(y - 120));
            assert!(from_middle <= f64::from(120 - MARGIN) + 3.0, "{what}: {x},{y} is {from_middle:.1} from the middle");
        }
        if let Across::Middle(_) = l.across {
            if apart(&columns, &strip) {
                assert!(columns.start >= 0, "{what}");
            } else {
                assert!(strip.start < columns.start && columns.end < strip.end, "{what}: {columns:?} is over the strip's edge");
                // Three digits lean out, clear of the strip's edge.
                assert!((columns.start + columns.end - 2 * axis).abs() <= if columns.len() > 34 { 6 } else { 1 }, "{what}: {columns:?} is off the strip's axis");
            }
        } else {
            assert!(apart(&columns, &strip), "{what}: {columns:?} is on the strip");
            let at = if look.side == Side::Right { columns.end } else { columns.start };
            // A mark leads its text away from the edge on the left, and an arrow its heading.
            assert!(at == edge || look.side == Side::Left && (at == edge + 30 || at == edge + LED && arrow.as_ref().is_some_and(|a| !apart(a, &rows))), "{what}: ends at {at}, not {edge}");
        }
        // It is all on one colour, the one its ink was picked for.
        let (mut on, mut whole) = (under, true);
        for f in fills(g) {
            let (fc, fr) = (f.columns.0..f.columns.1, f.rows.0..f.rows.1);
            if !apart(&fc, &columns) && !apart(&fr, &rows) {
                whole = fc.start <= columns.start && columns.end <= fc.end && fr.start <= rows.start && rows.end <= fr.end;
                on = f.colour;
                assert!(whole, "{what}: {columns:?} {rows:?} is half on {f:?}");
            }
        }
        assert!(whole && l.paint.ground == on, "{what}: inked for {:?}, on {on:?}", l.paint.ground);
        for (other, (c, r)) in &boxes {
            assert!(apart(c, &columns) || apart(r, &rows), "{what} meets {other}");
        }
        boxes.push((what, (columns, rows)));
        assert!(i32::from(l.font.face.px) >= i32::from(SMALL.face.px) || l.text().starts_with(|c: char| c >= '\u{E000}'), "smaller than anything may be");
    }
}

/// The rules of a screen with no strip: its lines are clear of the round edge, of each other and of
/// what is drawn, each on the one colour its ink was picked for.
#[allow(dead_code, reason = "only the faces have no strip")]
pub fn check_whole(what: &str, g: &Glass) {
    let mut boxes: Vec<(String, Boxed)> = Vec::new();
    let mut fb = vec![g.ground().0; (WIDTH * HEIGHT) as usize];
    if let Some(art) = g.art() {
        art.draw(&mut fb, &(0..W), &(0..W));
    }
    for l in g.lines() {
        let what = format!("{what}: {:?}", l.text());
        let (columns, rows) = ink(l).unwrap_or_else(|| panic!("{what} is blank"));
        for (x, y) in [(columns.start, rows.start), (columns.end, rows.start), (columns.start, rows.end), (columns.end, rows.end)] {
            assert!(f64::from(x - 120).hypot(f64::from(y - 120)) <= f64::from(120 - MARGIN) + 3.0, "{what}: {x},{y} is at the edge");
        }
        let on = fills(g).rfind(|f| !apart(&(f.columns.0..f.columns.1), &columns) && !apart(&(f.rows.0..f.rows.1), &rows));
        assert!(on.is_none_or(|f| f.rows.0 <= rows.start && rows.end <= f.rows.1), "{what} is half on {on:?}");
        assert_eq!(l.paint.ground, on.map_or(g.ground(), |f| f.colour), "{what}");
        for (x, y) in columns.clone().flat_map(|x| rows.clone().map(move |y| (x, y))) {
            assert_eq!(fb[usize::try_from(y * W + x).unwrap()], g.ground().0, "{what} meets the picture at {x},{y}");
        }
        for (other, (c, r)) in &boxes {
            assert!(apart(c, &columns) || apart(r, &rows), "{what} meets {other}");
        }
        boxes.push((what, (columns, rows)));
    }
}

pub fn looks(l: &Locale, f: &mut impl FnMut(&str, Look)) {
    for scheme in Scheme::ALL.into_iter().flat_map(|s| [*s, s.white()]) {
        for side in SIDES {
            for (under, large) in [(false, false), (true, false), (true, true)] {
                f(&format!("{} on {:?}, {side:?}, under {under}, large {large}, {}", scheme.name, scheme.base.ground, l.tag), Look { scheme, side, locale: l, under, large });
            }
        }
    }
}

/// A partial repaint from each frame to others leaves what a whole render draws.
pub fn repaints(frames: &[Glass]) {
    let pixels = |g: &Glass| {
        let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
        assert!(render(&mut fb, g));
        fb
    };
    // Each beside the next, and beside one of another look.
    for stride in [1, 5, frames.len() / 3 + 1] {
        let mut fb = pixels(&frames[0]);
        let mut scene = Scene::of(&frames[0]);
        for i in 1..frames.len() {
            let after = &frames[i * stride % frames.len()];
            let next = Scene::of(after);
            for columns in strips(&next.changed_columns(Some(&scene)), 16) {
                assert!(repaint(&mut fb, &next, Some(&scene), columns));
            }
            let wrong: Vec<_> = fb.iter().zip(pixels(after)).enumerate().filter(|(_, (a, b))| **a != *b).map(|(at, (a, b))| (at % 240, at / 240, *a, b)).collect();
            assert!(wrong.is_empty(), "{stride}: frame {i}: {:?} of {}, {after:?}", &wrong[..wrong.len().min(8)], wrong.len());
            scene = next;
        }
    }
}

/// That each of `drawn` is, to the pixel, the one last looked at: `tests/drawn/NAME.txt` keeps a
/// sum of each. After a change that is meant, look at the pictures the examples write, then
/// write the sums again with `DRAWN=write cargo test -p wrist-display`.
#[allow(dead_code, reason = "not every page is pinned")]
pub fn pinned(name: &str, drawn: impl IntoIterator<Item = (String, Glass)>) {
    let sum = |g: &Glass| {
        let mut fb = vec![0; (WIDTH * HEIGHT) as usize];
        assert!(render(&mut fb, g));
        // FNV-1a.
        fb.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    };
    let now: BTreeSet<_> = drawn.into_iter().map(|(what, g)| format!("{what}: {:016x}", sum(&g))).collect();
    let path = format!("{}/tests/drawn/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("DRAWN").is_some_and(|v| v == "write") {
        std::fs::write(&path, now.iter().map(String::as_str).chain([""]).collect::<Vec<_>>().join("\n")).unwrap();
    }
    let seen = std::fs::read_to_string(&path).unwrap();
    let seen: BTreeSet<_> = seen.lines().map(str::to_owned).collect();
    let changed: Vec<_> = now.symmetric_difference(&seen).collect();
    assert!(changed.is_empty(), "not drawn as when last looked at: {changed:#?}");
}
