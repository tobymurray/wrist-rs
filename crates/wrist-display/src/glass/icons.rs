//! The icons of the strip and the widgets, one size and one weight: a face, so that they are laid
//! out, coloured and repainted as text is.

// The art is a few pixels across, so every cast in building it is exact.
#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use incised_text::{Face, Node};

use crate::glass::text::Font;

/// The square each is drawn in.
pub const SIZE: usize = 22;

/// Each pixel's coverage: a space, `-`, `+` and `#`, none to full.
type Art = [&'static str; SIZE];

/// What an icon says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// Opens what is shown.
    Open,
    /// Starts it.
    Go,
    /// Chooses or keeps it.
    Accept,
    Menu,
    Lap,
    Heart,
    Bell,
    Battery,
    /// Before a heading: a page is under this one.
    Under,
    /// Changes it to the next in place.
    Next,
    /// Says it is not so.
    Refuse,
    Pause,
}

impl Icon {
    pub const ALL: [Self; 12] = [Self::Open, Self::Go, Self::Accept, Self::Menu, Self::Lap, Self::Heart, Self::Bell, Self::Battery, Self::Under, Self::Next, Self::Refuse, Self::Pause];

    /// The character that draws it in [`FONT`].
    #[must_use]
    pub const fn char(self) -> char {
        match char::from_u32(FIRST + self as u32) {
            Some(c) => c,
            None => '?',
        }
    }

    const fn art(self) -> &'static Art {
        match self {
            Self::Open => &OPEN,
            Self::Go => &GO,
            Self::Accept => &ACCEPT,
            Self::Menu => &MENU,
            Self::Lap => &LAP,
            Self::Heart => &HEART,
            Self::Bell => &BELL,
            Self::Battery => &BATTERY,
            Self::Under => &UNDER,
            Self::Next => &NEXT,
            Self::Refuse => &REFUSE,
            Self::Pause => &PAUSE,
        }
    }
}

/// In the Private Use Area.
const FIRST: u32 = 0xE100;

const fn level(art: &Art, x: usize, y: usize) -> u8 {
    match art[y].as_bytes()[x] {
        b'#' => 3,
        b'+' => 2,
        b'-' => 1,
        _ => 0,
    }
}

/// Its inked columns and rows, `(x0, x1, y0, y1)`.
const fn bounds(art: &Art) -> (usize, usize, usize, usize) {
    let (mut x0, mut x1, mut y0, mut y1) = (SIZE, 0, SIZE, 0);
    let mut p = 0;
    while p < SIZE * SIZE {
        let (x, y) = (p % SIZE, p / SIZE);
        if level(art, x, y) != 0 {
            (x0, x1) = (if x < x0 { x } else { x0 }, if x + 1 > x1 { x + 1 } else { x1 });
            (y0, y1) = (if y < y0 { y } else { y0 }, if y + 1 > y1 { y + 1 } else { y1 });
        }
        p += 1;
    }
    (x0, x1, y0, y1)
}

const COUNT: usize = Icon::ALL.len();
const BYTES: usize = COUNT * (SIZE * SIZE).div_ceil(4);

/// Every icon's node, cropped to its ink, and the 2 bpp bitstream they index.
const BUILT: ([Node; COUNT], [u8; BYTES]) = {
    let mut nodes = [Node { off: 0, cp: 0, w: 0, h: 0, top: 0, left: 0, adv: 0, flags: 0 }; COUNT];
    let mut data = [0u8; BYTES];
    let (mut off, mut i) = (0, 0);
    while i < COUNT {
        let art = Icon::ALL[i].art();
        let (x0, x1, y0, y1) = bounds(art);
        let (w, h) = (x1 - x0, y1 - y0);
        let mut p = 0;
        while p < w * h {
            data[off + p / 4] |= level(art, x0 + p % w, y0 + p / w) << (2 * (p % 4));
            p += 1;
        }
        nodes[i] = Node { off: off as u32, cp: Icon::ALL[i].char() as u16, w: w as u8, h: h as u8, top: h as i8, left: 0, adv: w as u8, flags: 0 };
        off += (w * h).div_ceil(4);
        i += 1;
    }
    (nodes, data)
};

static NODES: [Node; COUNT] = BUILT.0;
static DATA: [u8; BYTES] = BUILT.1;

/// Each icon stands on the baseline, its ink its whole width.
pub static ICONS: Face = Face { px: SIZE as u8, ascent: SIZE as u8, descent: 0, flags: 0, nodes: &NODES, data: &DATA };

pub const FONT: Font = Font::new(&ICONS);

#[rustfmt::skip]
const NEXT: Art = [
    "             +        ",
    "             ##-      ",
    "             ###-     ",
    "             ####+    ",
    " ##################-  ",
    " ###################- ",
    " ###################- ",
    " ##################-  ",
    "             ####+    ",
    "             ###-     ",
    "        +    ##-      ",
    "       +#    +        ",
    "     -###             ",
    "    +####             ",
    "   +################# ",
    " -################### ",
    " -################### ",
    "  -################## ",
    "    +####             ",
    "     -###             ",
    "      -##             ",
    "        +             ",
];

#[rustfmt::skip]
const UNDER: Art = [
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    "            +###+     ",
    "           +###+      ",
    "          +###+       ",
    "         +###+        ",
    "        +###+         ",
    "       +###+          ",
    "       +###+          ",
    "        +###+         ",
    "         +###+        ",
    "          +###+       ",
    "           +###+      ",
    "            +###+     ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
];

#[rustfmt::skip]
const OPEN: Art = [
    "                      ",
    "     -##-             ",
    "     ####-            ",
    "     #####-           ",
    "     +#####-          ",
    "      +#####-         ",
    "       +#####-        ",
    "        +#####-       ",
    "         +#####-      ",
    "          +#####-     ",
    "           +#####     ",
    "           +#####     ",
    "          +#####-     ",
    "         +#####-      ",
    "        +#####-       ",
    "       +#####-        ",
    "      +#####-         ",
    "     +#####-          ",
    "     #####-           ",
    "     ####-            ",
    "     -##-             ",
    "                      ",
];

#[rustfmt::skip]
const GO: Art = [
    "                      ",
    "    -                 ",
    "    #+                ",
    "    ###-              ",
    "    ####+-            ",
    "    ######+           ",
    "    ########-         ",
    "    ##########-       ",
    "    ###########+      ",
    "    #############-    ",
    "    ###############-  ",
    "    ###############-  ",
    "    #############+    ",
    "    ###########+      ",
    "    ##########-       ",
    "    ########+         ",
    "    ######+           ",
    "    #####-            ",
    "    ###-              ",
    "    #+                ",
    "    -                 ",
    "                      ",
];

#[rustfmt::skip]
const ACCEPT: Art = [
    "                      ",
    "                      ",
    "                      ",
    "                 -##- ",
    "                -#### ",
    "                ##### ",
    "               +####+ ",
    "              +####+  ",
    "             +#####   ",
    "  --        -#####    ",
    " +##+      -#####-    ",
    " ####+    -#####-     ",
    " #####+   #####-      ",
    "  #####+ #####+       ",
    "   ##########+        ",
    "    ########+         ",
    "     #######          ",
    "      #####-          ",
    "       ###-           ",
    "        -             ",
    "                      ",
    "                      ",
];

#[rustfmt::skip]
const MENU: Art = [
    "                      ",
    "                      ",
    "                      ",
    "  +################+  ",
    "  ##################  ",
    "  ##################  ",
    "  -++++++++++++++++-  ",
    "                      ",
    "                      ",
    "  -++++++++++++++++-  ",
    "  ##################  ",
    "  ##################  ",
    "  +################+  ",
    "                      ",
    "                      ",
    "  -++++++++++++++++-  ",
    "  ##################  ",
    "  ##################  ",
    "  +################+  ",
    "   ----------------   ",
    "                      ",
    "                      ",
];

#[rustfmt::skip]
const LAP: Art = [
    "                      ",
    "   +##-               ",
    "   ################+  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   #################  ",
    "   ################+  ",
    "   ###+               ",
    "   ###+               ",
    "   ###+               ",
    "   ###+               ",
    "   ###+               ",
    "   ###+               ",
    "   ###+               ",
    "   +##-               ",
    "                      ",
];

#[rustfmt::skip]
const HEART: Art = [
    "                      ",
    "     --        --     ",
    "   +####-    -####+   ",
    "  +######+  +######+  ",
    " +########--########+ ",
    " #########++######### ",
    "-####################-",
    "-####################-",
    "-####################-",
    " #################### ",
    " -##################- ",
    "  +################+  ",
    "   ################   ",
    "    ##############    ",
    "     ############     ",
    "      +########+      ",
    "       +######+       ",
    "        +####+        ",
    "         +##+         ",
    "          ##          ",
    "          --          ",
    "                      ",
];

#[rustfmt::skip]
const BELL: Art = [
    "          --          ",
    "         +##+         ",
    "       -######-       ",
    "      +########+      ",
    "     +##########+     ",
    "     ############     ",
    "    +############+    ",
    "    +############+    ",
    "    +############+    ",
    "    +############+    ",
    "    +############+    ",
    "    +############+    ",
    "    ##############    ",
    "   -##############-   ",
    "   ################   ",
    "  +################+  ",
    " -##################- ",
    "        -####-        ",
    "        +####+        ",
    "        -####-        ",
    "         +##+         ",
    "          --          ",
];

#[rustfmt::skip]
const BATTERY: Art = [
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    " +################-   ",
    "-##################   ",
    "+###+++++++++++####   ",
    "+##-            ###-+-",
    "+##- +++++++++- +####+",
    "+##- #########+ +####+",
    "+##- #########+ +####+",
    "+##- +++++++++- +####+",
    "+##-            ###-+-",
    "+###+++++++++++####   ",
    "-##################   ",
    " +################-   ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
    "                      ",
];

const REFUSE: Art = [
    "                      ",
    "                      ",
    "  ###            ###  ",
    "  ####          ####  ",
    "  #####        #####  ",
    "   #####      #####   ",
    "    #####    #####    ",
    "     #####  #####     ",
    "      ##########      ",
    "       ########       ",
    "        ######        ",
    "        ######        ",
    "       ########       ",
    "      ##########      ",
    "     #####  #####     ",
    "    #####    #####    ",
    "   #####      #####   ",
    "  #####        #####  ",
    "  ####          ####  ",
    "  ###            ###  ",
    "                      ",
    "                      ",
];

const PAUSE: Art = [
    "                      ",
    "                      ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "   ######    ######   ",
    "                      ",
    "                      ",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_found_and_fills_most_of_its_square() {
        for icon in Icon::ALL {
            let n = ICONS.glyph(icon.char()).unwrap();
            // The arrow goes with small words.
            assert!(usize::from(n.w.max(n.h)) >= if icon == Icon::Under { 12 } else { SIZE - 4 }, "{icon:?}: {} x {}", n.w, n.h);
            assert!(icon.art().iter().all(|row| row.len() == SIZE), "{icon:?}");
        }
        assert!(NODES.windows(2).all(|p| p[0].cp < p[1].cp));
    }
}
