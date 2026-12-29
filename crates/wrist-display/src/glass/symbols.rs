//! Symbols drawn among words: a small face drawn here from outlines, which every [`Font`] falls
//! back to for the code points it lacks. Each symbol stands on the baseline.
//!
//! [`Font`]: crate::glass::text::Font

// The art is a few pixels across, so every cast in building it is exact.
#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss, clippy::many_single_char_names)]

use incised_text::{Face, Node};

use crate::glass::text::Tint;

/// What a symbol is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Bluetooth's rune: the phone's link.
    Rune,
    Heart,
    /// A map pin: GPS searching or fixed.
    Gps,
}

/// How a symbol is filled, which says how far along its link is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Linked and working: a heart filled; the rune between two dots.
    Solid,
    /// Linked, not yet working: a heart filled to half its height; the rune bare.
    Half,
    /// Looked for, or at rest: a heart's outline; the rune bare.
    Hollow,
    /// Stopped until the wearer acts: struck through.
    Struck,
}

/// A symbol as drawn: its shape, its fill and its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub shape: Shape,
    pub mark: Mark,
    pub tint: Tint,
}

impl Symbol {
    /// The character that draws it; [`Symbol::tint`] is the line's to apply.
    #[must_use]
    pub const fn char(self) -> char {
        symbol(self.shape, self.mark)
    }
}

/// The first code point, in the Private Use Area; then each shape's marks in turn, then
/// [`RECORDING`].
const FIRST: u32 = 0xE000;

/// A workout being recorded.
pub const RECORDING: char = match char::from_u32(FIRST + COUNT as u32) {
    Some(c) => c,
    None => '?',
};

const DISC: [&str; 12] = [
    "....####....",
    "..########..",
    ".##########.",
    ".##########.",
    "############",
    "############",
    "############",
    "############",
    ".##########.",
    ".##########.",
    "..########..",
    "....####....",
];

/// The character that draws `shape` with `mark`.
#[must_use]
pub const fn symbol(shape: Shape, mark: Mark) -> char {
    match char::from_u32(FIRST + 4 * shape as u32 + mark as u32) {
        Some(c) => c,
        None => '?',
    }
}

/// `#` inked, anything else not; every row as wide.
const RUNE: [&str; 22] = [
    "......###.....",
    "......####....",
    "......#####...",
    "......######..",
    "###...###.###.",
    ".###..###..###",
    "..###.###..###",
    "...######.###.",
    "....########..",
    ".....######...",
    "......####....",
    "......####....",
    ".....######...",
    "....########..",
    "...######.###.",
    "..###.###..###",
    ".###..###..###",
    "###...###.###.",
    "......######..",
    "......#####...",
    "......####....",
    "......###.....",
];

/// A linked rune's symbol is this much wider each side than the rune, room for its dots.
const RUNE_PAD: i32 = 3;

/// The dots either side of a linked rune, two pixels square: each one's top left.
const DOTS: [(i32, i32); 2] = [(0, MIDDLE), (2 * RUNE_PAD + RUNE[0].len() as i32 - 2, MIDDLE)];

/// The dots' top row: about the rune's middle.
const MIDDLE: i32 = RUNE.len() as i32 / 2 - 1;

const HEART: [&str; 14] = [
    "..####....####..",
    ".######..######.",
    "################",
    "################",
    "################",
    "################",
    "################",
    ".##############.",
    "..############..",
    "...##########...",
    "....########....",
    ".....######.....",
    "......####......",
    ".......##.......",
];

const GPS: [&str; 14] = [
    "....####....",
    "..########..",
    ".##########.",
    ".##########.",
    "..########..",
    "...######...",
    "....####....",
    ".....##.....",
    ".....##.....",
    "....####....",
    "...######...",
    "..########..",
    ".##########.",
    "............",
];

/// How thick an outline is.
const STROKE: i32 = 2;

const fn inked(art: &[&str], x: i32, y: i32) -> bool {
    // A negative coordinate wraps past every length.
    let (x, y) = (x as usize, y as usize);
    y < art.len() && x < art[y].len() && art[y].as_bytes()[x] == b'#'
}

/// On the silhouette's edge: within [`STROKE`] steps, across or down, of a pixel off it.
const fn edge(art: &[&str], x: i32, y: i32) -> bool {
    let mut py = y - STROKE;
    while py <= y + STROKE {
        let mut px = x - STROKE;
        while px <= x + STROKE {
            if (px - x).abs() + (py - y).abs() <= STROKE && !inked(art, px, py) {
                return true;
            }
            px += 1;
        }
        py += 1;
    }
    false
}

/// The square of the distance from the line from the top right corner to the bottom left, times
/// the square of its length.
const fn from_slash(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (a, b) = (h - 1, w - 1);
    let d = x * a + y * b - a * b;
    d * d
}

/// Within a pixel of the line from the top right corner to the bottom left.
const fn slash(w: i32, h: i32, x: i32, y: i32) -> bool {
    let (a, b) = (h - 1, w - 1);
    from_slash(w, h, x, y) <= a * a + b * b
}

const fn lit_heart(art: &[&str], mark: Mark, x: i32, y: i32) -> bool {
    let (w, h) = (art[0].len() as i32, art.len() as i32);
    if !inked(art, x, y) {
        return false;
    }
    match mark {
        Mark::Solid => true,
        Mark::Half => edge(art, x, y) || y >= h / 2,
        Mark::Hollow => edge(art, x, y),
        Mark::Struck => edge(art, x, y) || slash(w, h, x, y),
    }
}

/// The rune; between two dots when linked; struck through, the rune cut back a pixel each side of
/// the stroke so it reads apart.
const fn lit_rune(mark: Mark, x: i32, y: i32) -> bool {
    let pad = if matches!(mark, Mark::Solid | Mark::Struck) { RUNE_PAD } else { 0 };
    let (rx, w, h) = (x - pad, RUNE[0].len() as i32, RUNE.len() as i32);
    match mark {
        Mark::Solid => {
            let mut i = 0;
            while i < DOTS.len() {
                let (dx, dy) = DOTS[i];
                if x >= dx && x < dx + 2 && y >= dy && y < dy + 2 {
                    return true;
                }
                i += 1;
            }
            inked(&RUNE, rx, y)
        }
        Mark::Half | Mark::Hollow => inked(&RUNE, rx, y),
        Mark::Struck => {
            // From the box's top left, across the rune's arms rather than along them, and past
            // the rune each side so it reads as a stroke over it.
            let (bw, a, b) = (w + 2 * RUNE_PAD, h - 1, w + 2 * RUNE_PAD - 1);
            let mx = bw - 1 - x;
            slash(bw, h, mx, y) || (inked(&RUNE, rx, y) && from_slash(bw, h, mx, y) > 4 * (a * a + b * b))
        }
    }
}

const MARKS: [Mark; 4] = [Mark::Solid, Mark::Half, Mark::Hollow, Mark::Struck];
const SHAPES: [Shape; 3] = [Shape::Rune, Shape::Heart, Shape::Gps];
const COUNT: usize = SHAPES.len() * MARKS.len();

/// A symbol's width and height.
const fn size(shape: Shape, mark: Mark) -> (usize, usize) {
    match (shape, mark) {
        (Shape::Rune, Mark::Solid | Mark::Struck) => (RUNE[0].len() + 2 * RUNE_PAD as usize, RUNE.len()),
        (Shape::Rune, _) => (RUNE[0].len(), RUNE.len()),
        (Shape::Heart, _) => (HEART[0].len(), HEART.len()),
        (Shape::Gps, _) => (GPS[0].len(), GPS.len()),
    }
}

const fn bytes(shape: Shape, mark: Mark) -> usize {
    let (w, h) = size(shape, mark);
    (w * h).div_ceil(4)
}

const DISC_BYTES: usize = (DISC[0].len() * DISC.len()).div_ceil(4);

const DATA_LEN: usize = {
    let mut n = DISC_BYTES;
    let mut i = 0;
    while i < COUNT {
        n += bytes(SHAPES[i / MARKS.len()], MARKS[i % MARKS.len()]);
        i += 1;
    }
    n
};

/// Every symbol's node, and the 2 bpp bitstream they index, every pixel full or empty.
const BUILT: ([Node; COUNT + 1], [u8; DATA_LEN]) = {
    let mut nodes = [Node { off: 0, cp: 0, w: 0, h: 0, top: 0, left: 0, adv: 0, flags: 0 }; COUNT + 1];
    let mut data = [0u8; DATA_LEN];
    let mut off = 0;
    let mut i = 0;
    while i < COUNT {
        let (shape, mark) = (SHAPES[i / MARKS.len()], MARKS[i % MARKS.len()]);
        let (w, h) = size(shape, mark);
        let mut p = 0;
        while p < w * h {
            let (x, y) = ((p % w) as i32, (p / w) as i32);
            let on = match shape {
                Shape::Rune => lit_rune(mark, x, y),
                Shape::Heart => lit_heart(&HEART, mark, x, y),
                Shape::Gps => lit_heart(&GPS, mark, x, y),
            };
            data[off + p / 4] |= (if on { 3 } else { 0 }) << (2 * (p % 4));
            p += 1;
        }
        nodes[i] = Node { off: off as u32, cp: symbol(shape, mark) as u16, w: w as u8, h: h as u8, top: h as i8, left: 1, adv: w as u8 + 2, flags: 0 };
        off += bytes(shape, mark);
        i += 1;
    }
    let (w, h) = (DISC[0].len(), DISC.len());
    let mut p = 0;
    while p < w * h {
        data[off + p / 4] |= (if inked(&DISC, (p % w) as i32, (p / w) as i32) { 3 } else { 0 }) << (2 * (p % 4));
        p += 1;
    }
    nodes[COUNT] = Node { off: off as u32, cp: RECORDING as u16, w: w as u8, h: h as u8, top: h as i8, left: 1, adv: w as u8 + 2, flags: 0 };
    (nodes, data)
};

static NODES: [Node; COUNT + 1] = BUILT.0;
static DATA: [u8; DATA_LEN] = BUILT.1;

/// The symbols, hard-aliased.
pub static SYMBOLS: Face = Face { px: 22, ascent: 22, descent: 0, flags: 1, nodes: &NODES, data: &DATA };

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    /// The symbol as rows of `#` and `.`, as the face draws it.
    fn drawn(c: char) -> Vec<String> {
        let n = SYMBOLS.glyph(c).unwrap();
        (0..usize::from(n.h))
            .map(|y| {
                (0..usize::from(n.w))
                    .map(|x| {
                        let i = n.off as usize * 4 + y * usize::from(n.w) + x;
                        if (SYMBOLS.data[i / 4] >> (2 * (i % 4))) & 3 == 3 { '#' } else { '.' }
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_symbol_is_found_by_its_character_and_stands_on_the_baseline_apart() {
        for shape in SHAPES {
            for mark in MARKS {
                let n = SYMBOLS.glyph(symbol(shape, mark)).unwrap();
                assert_eq!(i32::from(n.top), i32::from(n.h), "{shape:?} {mark:?}");
                assert!(i32::from(n.left) > 0 && i32::from(n.left) + i32::from(n.w) < i32::from(n.adv), "{shape:?} {mark:?}: a gap each side");
            }
        }
        assert!(NODES.windows(2).all(|p| p[0].cp < p[1].cp));
    }

    /// Every symbol, pixel for pixel.
    const DRAWN: [(Shape, Mark, &[&str]); 10] = [
        (
            Shape::Rune,
            Mark::Solid,
            &[
                ".........###........",
                ".........####.......",
                ".........#####......",
                ".........######.....",
                "...###...###.###....",
                "....###..###..###...",
                ".....###.###..###...",
                "......######.###....",
                ".......########.....",
                "........######......",
                "##.......####.....##",
                "##.......####.....##",
                "........######......",
                ".......########.....",
                "......######.###....",
                ".....###.###..###...",
                "....###..###..###...",
                "...###...###.###....",
                ".........######.....",
                ".........#####......",
                ".........####.......",
                ".........###........",
            ],
        ),
        (
            Shape::Rune,
            Mark::Half,
            &[
                "......###.....",
                "......####....",
                "......#####...",
                "......######..",
                "###...###.###.",
                ".###..###..###",
                "..###.###..###",
                "...######.###.",
                "....########..",
                ".....######...",
                "......####....",
                "......####....",
                ".....######...",
                "....########..",
                "...######.###.",
                "..###.###..###",
                ".###..###..###",
                "###...###.###.",
                "......######..",
                "......#####...",
                "......####....",
                "......###.....",
            ],
        ),
        (
            Shape::Rune,
            Mark::Hollow,
            &[
                "......###.....",
                "......####....",
                "......#####...",
                "......######..",
                "###...###.###.",
                ".###..###..###",
                "..###.###..###",
                "...######.###.",
                "....########..",
                ".....######...",
                "......####....",
                "......####....",
                ".....######...",
                "....########..",
                "...######.###.",
                "..###.###..###",
                ".###..###..###",
                "###...###.###.",
                "......######..",
                "......#####...",
                "......####....",
                "......###.....",
            ],
        ),
        (
            Shape::Rune,
            Mark::Struck,
            &[
                "##.......###........",
                "###......####.......",
                ".###.....#####......",
                "..###....######.....",
                "...##....###.###....",
                "....##...###..###...",
                ".....##..###..###...",
                ".....###..##.###....",
                "......###.#####.....",
                ".......###.###......",
                "........###.#.......",
                ".........###........",
                "........#.###.......",
                ".......###.###......",
                "......####..###.....",
                ".....###.##..##.....",
                "....###..###..##....",
                "...###...###...##...",
                ".........#####.###..",
                ".........#####..###.",
                ".........####....###",
                ".........###......##",
            ],
        ),
        (
            Shape::Heart,
            Mark::Solid,
            &[
                "..####....####..",
                ".######..######.",
                "################",
                "################",
                "################",
                "################",
                "################",
                ".##############.",
                "..############..",
                "...##########...",
                "....########....",
                ".....######.....",
                "......####......",
                ".......##.......",
            ],
        ),
        (
            Shape::Heart,
            Mark::Half,
            &[
                "..####....####..",
                ".######..######.",
                "##....####....##",
                "##.....##.....##",
                "##............##",
                "##............##",
                "##............##",
                ".##############.",
                "..############..",
                "...##########...",
                "....########....",
                ".....######.....",
                "......####......",
                ".......##.......",
            ],
        ),
        (
            Shape::Heart,
            Mark::Hollow,
            &[
                "..####....####..",
                ".######..######.",
                "##....####....##",
                "##.....##.....##",
                "##............##",
                "##............##",
                "##............##",
                ".##..........##.",
                "..##........##..",
                "...##......##...",
                "....##....##....",
                ".....##..##.....",
                "......####......",
                ".......##.......",
            ],
        ),
        (
            Shape::Heart,
            Mark::Struck,
            &[
                "..####....####..",
                ".######..######.",
                "##....####..####",
                "##.....##..#####",
                "##.......###..##",
                "##......###...##",
                "##.....###....##",
                ".##...###....##.",
                "..##.###....##..",
                "...####....##...",
                "....##....##....",
                ".....##..##.....",
                "......####......",
                ".......##.......",
            ],
        ),
        (Shape::Gps, Mark::Hollow, &["....####....", "..########..", ".###....###.", ".##......##.", "..##....##..", "...##..##...", "....####....", ".....##.....", ".....##.....", "....####....", "...##..##...", "..########..", ".##########.", "............"]),
        (Shape::Gps, Mark::Solid, &["....####....", "..########..", ".##########.", ".##########.", "..########..", "...######...", "....####....", ".....##.....", ".....##.....", "....####....", "...######...", "..########..", ".##########.", "............"]),
    ];

    #[test]
    fn the_bitstream_ends_with_the_last_symbol() {
        let last = NODES[COUNT];
        assert_eq!(DATA.len(), last.off as usize + (usize::from(last.w) * usize::from(last.h)).div_ceil(4));
    }

    #[test]
    fn every_symbol_draws_as_drawn_here() {
        for (shape, mark, rows) in DRAWN {
            assert_eq!(drawn(symbol(shape, mark)), rows, "{shape:?} {mark:?}");
        }
        assert_eq!(drawn(RECORDING), DISC);
        let n = SYMBOLS.glyph(RECORDING).unwrap();
        assert_eq!(i32::from(n.top), i32::from(n.h));
        assert!(n.left > 0 && 2 * i32::from(n.left) + i32::from(n.w) == i32::from(n.adv), "an equal gap each side");
    }
}
