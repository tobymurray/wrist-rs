//! The glyph row's symbols: a small face drawn here from outlines, which every [`Font`] falls back
//! to for the code points it lacks. Each symbol stands on the baseline about as tall as a capital
//! of the words beside it.
//!
//! [`Font`]: crate::glass::text::Font

// The art is a few pixels across, so every cast in building it is exact.
#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss, clippy::many_single_char_names)]

use incised_text::{Face, Node};

/// What a symbol is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Phone,
    Heart,
}

/// How a symbol is filled, which says how far along its link is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Linked and working.
    Solid,
    /// Linked, not yet working: an outline filled to half its height.
    Half,
    /// Looked for: an outline.
    Hollow,
    /// Stopped until the wearer acts: an outline struck through.
    Struck,
}

/// The first code point, in the Private Use Area; then four marks for each shape in turn.
const FIRST: u32 = 0xE000;

/// The character that draws `shape` with `mark`.
#[must_use]
pub const fn symbol(shape: Shape, mark: Mark) -> char {
    match char::from_u32(FIRST + 4 * shape as u32 + mark as u32) {
        Some(c) => c,
        None => '?',
    }
}

/// `#` inked, anything else not; every row as wide.
const PHONE: [&str; 18] = [
    ".##########.",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    "############",
    ".##########.",
];

/// The solid phone's button, cut out of it: (column, row).
const BUTTON: [(usize, usize); 4] = [(5, 14), (6, 14), (5, 15), (6, 15)];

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

/// Within a pixel of the line from the top right corner to the bottom left.
const fn slash(w: i32, h: i32, x: i32, y: i32) -> bool {
    let (a, b) = (h - 1, w - 1);
    let d = x * a + y * b - a * b;
    d * d <= a * a + b * b
}

const fn lit(art: &[&str], shape: Shape, mark: Mark, x: i32, y: i32) -> bool {
    let (w, h) = (art[0].len() as i32, art.len() as i32);
    if !inked(art, x, y) {
        return false;
    }
    match mark {
        Mark::Solid => {
            let mut i = 0;
            while i < BUTTON.len() {
                if matches!(shape, Shape::Phone) && BUTTON[i].0 as i32 == x && BUTTON[i].1 as i32 == y {
                    return false;
                }
                i += 1;
            }
            true
        }
        Mark::Half => edge(art, x, y) || y >= h / 2,
        Mark::Hollow => edge(art, x, y),
        Mark::Struck => edge(art, x, y) || slash(w, h, x, y),
    }
}

const fn bytes(art: &[&str]) -> usize {
    (art[0].len() * art.len()).div_ceil(4)
}

const MARKS: [Mark; 4] = [Mark::Solid, Mark::Half, Mark::Hollow, Mark::Struck];
const SHAPES: [(Shape, &[&str]); 2] = [(Shape::Phone, &PHONE), (Shape::Heart, &HEART)];
const COUNT: usize = SHAPES.len() * MARKS.len();
const DATA_LEN: usize = MARKS.len() * (bytes(&PHONE) + bytes(&HEART));

/// Every symbol's node, and the 2 bpp bitstream they index, every pixel full or empty.
const BUILT: ([Node; COUNT], [u8; DATA_LEN]) = {
    let mut nodes = [Node { off: 0, cp: 0, w: 0, h: 0, top: 0, left: 0, adv: 0, flags: 0 }; COUNT];
    let mut data = [0u8; DATA_LEN];
    let mut off = 0;
    let mut s = 0;
    while s < SHAPES.len() {
        let (shape, art) = SHAPES[s];
        let (w, h) = (art[0].len(), art.len());
        let mut m = 0;
        while m < MARKS.len() {
            let mut i = 0;
            while i < w * h {
                let level = if lit(art, shape, MARKS[m], (i % w) as i32, (i / w) as i32) { 3 } else { 0 };
                data[off + i / 4] |= level << (2 * (i % 4));
                i += 1;
            }
            nodes[s * MARKS.len() + m] = Node {
                off: off as u32,
                cp: symbol(shape, MARKS[m]) as u16,
                w: w as u8,
                h: h as u8,
                top: h as i8,
                left: 1,
                adv: w as u8 + 2,
                flags: 0,
            };
            off += bytes(art);
            m += 1;
        }
        s += 1;
    }
    (nodes, data)
};

static NODES: [Node; COUNT] = BUILT.0;
static DATA: [u8; DATA_LEN] = BUILT.1;

/// The symbols, hard-aliased.
pub static SYMBOLS: Face = Face { px: 18, ascent: 18, descent: 0, flags: 1, nodes: &NODES, data: &DATA };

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
        for shape in [Shape::Phone, Shape::Heart] {
            for mark in MARKS {
                let n = SYMBOLS.glyph(symbol(shape, mark)).unwrap();
                assert_eq!(i32::from(n.top), i32::from(n.h), "{shape:?} {mark:?}");
                assert!(i32::from(n.left) > 0 && i32::from(n.left) + i32::from(n.w) < i32::from(n.adv), "{shape:?} {mark:?}: a gap each side");
            }
        }
        assert!(NODES.windows(2).all(|p| p[0].cp < p[1].cp));
    }

    /// Every symbol, pixel for pixel.
    const DRAWN: [(Shape, Mark, &[&str]); 8] = [
        (
            Shape::Phone,
            Mark::Solid,
            &[
                ".##########.",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "#####..#####",
                "#####..#####",
                "############",
                ".##########.",
            ],
        ),
        (
            Shape::Phone,
            Mark::Half,
            &[
                ".##########.",
                "############",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                "############",
                ".##########.",
            ],
        ),
        (
            Shape::Phone,
            Mark::Hollow,
            &[
                ".##########.",
                "############",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "##........##",
                "############",
                ".##########.",
            ],
        ),
        (
            Shape::Phone,
            Mark::Struck,
            &[
                ".##########.",
                "############",
                "##.......###",
                "##......####",
                "##......####",
                "##.....##.##",
                "##....###.##",
                "##....##..##",
                "##...###..##",
                "##..###...##",
                "##..##....##",
                "##.###....##",
                "##.##.....##",
                "####......##",
                "####......##",
                "###.......##",
                "############",
                ".##########.",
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
    ];

    #[test]
    fn the_bitstream_ends_with_the_last_symbol() {
        let last = NODES[COUNT - 1];
        assert_eq!(DATA.len(), last.off as usize + (usize::from(last.w) * usize::from(last.h)).div_ceil(4));
    }

    #[test]
    fn every_symbol_draws_as_drawn_here() {
        for (shape, mark, rows) in DRAWN {
            assert_eq!(drawn(symbol(shape, mark)), rows, "{shape:?} {mark:?}");
        }
    }
}
