//! Lines of text, placed where the disc can show them; a number that changes in place is set in
//! figures of one width, so in a line centred by its advance what did not change stays put.

use core::ops::Range;

use embedded_graphics::draw_target::DrawTarget;
use incised_text::{chars, Face, Style};
use inscribed_disc::geometry::lit_start;
use inscribed_disc::{Abgr2222, Surface};

use crate::glass::scheme::Paint;
use crate::glass::symbols::SYMBOLS;
use crate::glass::{HEIGHT, MARGIN, WIDTH};

/// The most UTF-8 bytes a line holds.
pub const LINE_BYTES: usize = 32;

#[allow(clippy::cast_possible_wrap)]
const W: i32 = WIDTH as i32;
#[allow(clippy::cast_possible_wrap)]
const H: i32 = HEIGHT as i32;
/// Where every line's advance is centred.
const CENTRE: i32 = W / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overflow;

/// A digit's width, by Unicode's definition.
const FIGURE_DASH: char = '\u{2012}';
const MINUS: char = '\u{2212}';
const ELLIPSIS: char = '\u{2026}';

/// Text, cut only between characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    buf: [u8; LINE_BYTES],
    len: u8,
    /// Bit `i` set when byte `i` is a digit of a reading or the time.
    figures: u32,
    /// Bits `2 * i` and `2 * i + 1`: the [`Tint`] byte `i` is drawn in.
    tints: u64,
    /// What is pushed now is drawn in.
    tint: Tint,
}

/// The colour a character is drawn in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tint {
    /// The line's own ink.
    #[default]
    Ink,
    /// Grey.
    Dim,
    /// Bluetooth's blue.
    Blue,
    /// Stopped until the wearer acts.
    Amber,
}

impl Tint {
    pub const ALL: [Self; 4] = [Self::Ink, Self::Dim, Self::Blue, Self::Amber];

    /// The colour, `ink` being the line's.
    #[must_use]
    pub const fn on(self, ink: Abgr2222) -> Abgr2222 {
        match self {
            Self::Ink => ink,
            Self::Dim => DIM,
            Self::Blue => crate::glass::RING_COLOR,
            Self::Amber => Abgr2222::AMBER,
        }
    }

    const fn of(bits: u64) -> Self {
        Self::ALL[(bits & 3) as usize]
    }
}

/// The bits of [`Line::tints`] below byte `at`.
const fn tints_below(at: usize) -> u64 {
    (1 << (2 * at)) - 1
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

impl Line {
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: [0; LINE_BYTES], len: 0, figures: 0, tints: 0, tint: Tint::Ink }
    }

    /// Words and numbers come only through [`crate::l10n::Sink`].
    fn push(&mut self, s: &str, figures: bool) -> Result<(), Overflow> {
        for c in s.chars() {
            let at = usize::from(self.len);
            let dst = self.buf.get_mut(at..at + c.len_utf8()).ok_or(Overflow)?;
            self.len += u8::try_from(c.encode_utf8(dst).len()).map_err(|_| Overflow)?;
            if figures {
                self.figures |= 1 << at;
            }
            self.tints |= (self.tint as u64) << (2 * at);
        }
        Ok(())
    }

    /// What `f` pushes, drawn grey.
    ///
    /// # Errors
    /// `f`'s.
    pub fn dimmed(&mut self, f: impl FnOnce(&mut Self) -> Result<(), Overflow>) -> Result<(), Overflow> {
        self.tinted(Tint::Dim, f)
    }

    /// What `f` pushes, drawn in `tint`.
    ///
    /// # Errors
    /// `f`'s.
    pub fn tinted(&mut self, tint: Tint, f: impl FnOnce(&mut Self) -> Result<(), Overflow>) -> Result<(), Overflow> {
        let was = core::mem::replace(&mut self.tint, tint);
        let pushed = f(self);
        self.tint = was;
        pushed
    }

    /// Data that does not change while it is shown, in the face's own widths.
    ///
    /// # Errors
    /// [`Overflow`] when it did not all fit; the characters that fitted are kept.
    pub fn push_verbatim(&mut self, s: &str) -> Result<(), Overflow> {
        self.push(s, false)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..usize::from(self.len)]).unwrap_or("")
    }

    /// The text before byte `at` and after it, each as this line marked it; `None` unless `at`
    /// is a character boundary inside the line.
    #[must_use]
    pub fn split(&self, at: usize) -> Option<(Self, Self)> {
        if at == 0 || at >= usize::from(self.len) || !self.as_str().is_char_boundary(at) {
            return None;
        }
        let mut head = *self;
        head.len = u8::try_from(at).ok()?;
        head.figures &= (1 << at) - 1;
        head.tints &= tints_below(at);
        let mut tail = Self::new();
        tail.len = self.len - head.len;
        tail.buf[..usize::from(tail.len)].copy_from_slice(&self.buf[at..usize::from(self.len)]);
        tail.figures = self.figures >> at;
        tail.tints = self.tints >> (2 * at);
        Some((head, tail))
    }

    fn pop(&mut self) {
        if let Some((i, _)) = self.as_str().char_indices().next_back() {
            self.len = u8::try_from(i).unwrap_or(0);
            self.figures &= (1 << i) - 1;
            self.tints &= tints_below(i);
        }
    }

    /// Each character as the face looks it up, and whether it takes a figure's cell.
    fn chars(&self) -> impl Iterator<Item = (char, bool)> + '_ {
        self.shown().map(|(c, figure, _)| (c, figure))
    }

    /// The tint of each character of [`Line::chars`]: its first byte's.
    fn tints(&self) -> impl Iterator<Item = Tint> + '_ {
        let mut source = self.as_str().char_indices();
        chars(self.as_str()).map(move |c| {
            let (i, first) = source.next().unwrap_or((0, c));
            if first != c {
                source.next();
            }
            Tint::of(self.tints >> (2 * i))
        })
    }

    /// [`Line::chars`], each with what it shows once the line loses its last character: the
    /// first of two characters composed into one, or nothing.
    fn shown(&self) -> impl Iterator<Item = (char, bool, Option<(char, bool)>)> + '_ {
        let mut source = self.as_str().char_indices();
        let figure = move |c: char, i: usize| (c.is_ascii_digit() && self.figures & (1 << i) != 0) || c == FIGURE_DASH;
        chars(self.as_str()).map(move |c| {
            let (i, first) = source.next().unwrap_or((0, c));
            let base = (first != c).then(|| {
                source.next();
                (first, figure(first, i))
            });
            (c, figure(c, i), base)
        })
    }
}

/// Writes right-aligned into `buf` and returns the used tail.
pub fn fmt_u32(buf: &mut [u8; 11], value: u32) -> &str {
    let mut n = value;
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + u8::try_from(n % 10).unwrap_or(0);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    core::str::from_utf8(&buf[i..]).unwrap_or("?")
}

impl crate::l10n::Sink for Line {
    type Error = Overflow;

    fn text(&mut self, s: &str) -> Result<(), Overflow> {
        self.push(s, false)
    }

    fn number(&mut self, n: u32) -> Result<(), Overflow> {
        let mut digits = [0u8; 11];
        self.push(fmt_u32(&mut digits, n), true)
    }

    fn two_digits(&mut self, n: u8) -> Result<(), Overflow> {
        let n = n % 100;
        let digits = [b'0' + n / 10, b'0' + n % 10];
        self.push(core::str::from_utf8(&digits).unwrap_or("??"), true)
    }

    fn day(&mut self, d: u8) -> Result<(), Overflow> {
        let mut digits = [0u8; 11];
        self.push(fmt_u32(&mut digits, u32::from(d)), false)
    }
}

/// One size of type, and the face whose digits are its figures.
#[derive(Clone, Copy)]
pub struct Font {
    pub face: &'static Face,
    pub figures: &'static Face,
}

impl Font {
    #[must_use]
    pub const fn new(face: &'static Face) -> Self {
        Self { face, figures: face }
    }

    fn same(&self, other: &Self) -> bool {
        core::ptr::eq(self.face, other.face) && core::ptr::eq(self.figures, other.figures)
    }

    /// The face that draws `c`, and the character it draws: a figure dash the face lacks as its
    /// minus sign, which sits where figures do, and a symbol from [`SYMBOLS`].
    pub(crate) fn source(&self, c: char, figure: bool) -> (&'static Face, char) {
        if figure && self.figures.glyph(c).is_some() {
            (self.figures, c)
        } else if c == FIGURE_DASH && self.face.glyph(c).is_none() {
            (self.face, if self.face.glyph(MINUS).is_some() { MINUS } else { '-' })
        } else if self.face.glyph(c).is_none() && SYMBOLS.glyph(c).is_some() {
            (&SYMBOLS, c)
        } else {
            (self.face, c)
        }
    }

    /// `Face::measure` of `c` alone, read straight from its glyph when it has one.
    fn measure(&self, c: char, figure: bool) -> Metrics {
        let (face, c) = self.source(c, figure);
        match face.glyph(c) {
            Some(n) if n.w > 0 => {
                let (left, top) = (i32::from(n.left), -i32::from(n.top));
                Metrics {
                    advance: i32::from(n.adv),
                    ink_left: left,
                    ink_right: left + i32::from(n.w),
                    ink_top: top,
                    ink_bottom: top + i32::from(n.h),
                }
            }
            Some(n) => Metrics { advance: i32::from(n.adv), ..Metrics::default() },
            None => {
                let mut buf = [0u8; 4];
                face.measure(c.encode_utf8(&mut buf)).into()
            }
        }
    }

    /// A figure's cell: the widest of the figures' digits.
    fn figure_width(&self) -> i32 {
        ('0'..='9').filter_map(|c| self.figures.glyph(c)).map(|n| i32::from(n.adv)).max().unwrap_or(0)
    }

    /// The characters of `text` that would draw as a missing box.
    pub fn uncovered<'a>(&'a self, text: &'a str) -> impl Iterator<Item = char> + 'a {
        chars(text).filter(move |&c| {
            let (face, drawn) = self.source(c, false);
            face.glyph(drawn).is_none()
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Metrics {
    advance: i32,
    ink_left: i32,
    ink_right: i32,
    ink_top: i32,
    ink_bottom: i32,
}

impl From<incised_text::Measure> for Metrics {
    fn from(m: incised_text::Measure) -> Self {
        let incised_text::Measure { advance, ink_left, ink_right, ink_top, ink_bottom, .. } = m;
        Self { advance, ink_left, ink_right, ink_top, ink_bottom }
    }
}

/// One character of a line where it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub ch: char,
    /// Where its cell starts; every figure's cell is as wide.
    pub pen: i32,
    pub advance: i32,
    /// Its inked columns; empty for a character with no ink.
    pub ink: (i32, i32),
    /// Where its face draws it from.
    pub(crate) x: i32,
    pub(crate) figure: bool,
    pub tint: Tint,
}

/// Where a line sits across the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Across {
    /// Its advance centred on the panel.
    #[default]
    Panel,
    /// Its ink starting at a column.
    From(i32),
    /// Its ink ending before a column, so lines share an edge whatever their last character.
    To(i32),
    /// Its ink centred on a column.
    Middle(i32),
}

/// Each character of `line` in `font`, placed `across`.
fn layout<'a>(font: &'a Font, line: &'a Line, across: Across) -> impl Iterator<Item = Glyph> + 'a {
    let cell = font.figure_width();
    let cells = move || {
        line.chars().map(move |(ch, figure)| {
            let m = font.measure(ch, figure);
            (ch, figure, m, if figure { cell } else { m.advance })
        })
    };
    let inked = || {
        let mut pen = 0;
        cells()
            .filter_map(move |(_, figure, m, advance)| {
                let x = if figure { pen + (advance - m.advance) / 2 } else { pen };
                pen += advance;
                (m.ink_right > m.ink_left).then_some((x + m.ink_left, x + m.ink_right))
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
            .unwrap_or_default()
    };
    let mut pen = match across {
        Across::Panel => CENTRE - cells().map(|(.., a)| a).sum::<i32>() / 2,
        Across::From(x) => x - inked().0,
        Across::To(x) => x - inked().1,
        Across::Middle(x) => x - i32::midpoint(inked().0, inked().1),
    };
    cells().zip(line.tints()).map(move |((ch, figure, m, advance), tint)| {
        let x = if figure { pen + (advance - m.advance) / 2 } else { pen };
        let ink = if m.ink_right > m.ink_left { (x + m.ink_left, x + m.ink_right) } else { (x, x) };
        let g = Glyph { ch, pen, advance, ink, x, figure, tint };
        pen += advance;
        g
    })
}

/// How wide `line`'s ink is in `font`.
pub(crate) fn ink_width(font: &Font, line: &Line) -> i32 {
    let ink = layout(font, line, Across::From(0)).map(|g| g.ink.0..g.ink.1).filter(|r| !r.is_empty());
    ink.map(|r| r.end).max().unwrap_or(0)
}

/// `line`'s ink is inside `room`, and at least `margin` from the round edge.
pub(crate) fn within(font: &Font, baseline: i32, across: Across, line: &Line, (room, margin): (&Range<i32>, i32)) -> bool {
    let rows = ink_rows(font, line);
    let lit = (W - narrowest_chord(baseline + rows.start..baseline + rows.end)) / 2 + margin;
    layout(font, line, across).all(|g| g.ink.0 == g.ink.1 || (g.ink.0 >= room.start.max(lit) && g.ink.1 <= room.end.min(W - lit)))
}

/// The rows `line`'s ink takes in `font`, from the baseline.
pub(crate) fn ink_rows(font: &Font, line: &Line) -> Range<i32> {
    line.chars()
        .map(|(c, figure)| font.measure(c, figure))
        .filter(|m| m.ink_right > m.ink_left)
        .map(|m| m.ink_top..m.ink_bottom)
        .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
        .unwrap_or(0..0)
}

/// [`inscribed_disc::geometry::band_chord`] without a scan: chords narrow away from the centre,
/// so a band's narrowest is at one of its ends.
fn narrowest_chord(rows: Range<i32>) -> i32 {
    let chord = |y: i32| (W - 2 * lit_start(y, W, H)).max(0);
    if rows.is_empty() {
        0
    } else {
        chord(rows.start).min(chord(rows.end - 1))
    }
}

/// Whether `line` in `font`, centred on `baseline`, keeps all its ink [`MARGIN`] inside the glass
/// on every row the ink takes.
#[must_use]
pub fn fits(font: &Font, baseline: i32, line: &Line) -> bool {
    Cells::of(font, line).fits(baseline)
}

/// A line's characters measured once, so it can be tried at shorter lengths without measuring
/// it again: [`fits`] laid out from them.
struct Cells {
    at: [(Metrics, bool); LINE_BYTES],
    /// What the character at the same index shows once the line loses its last character.
    base: [Option<(char, bool)>; LINE_BYTES],
    n: usize,
    figure: i32,
}

impl Cells {
    fn of(font: &Font, line: &Line) -> Self {
        let mut cells = Self {
            at: [(Metrics::default(), false); LINE_BYTES],
            base: [None; LINE_BYTES],
            n: 0,
            figure: font.figure_width(),
        };
        for ((cell, base), (c, figure, first)) in cells.at.iter_mut().zip(&mut cells.base).zip(line.shown()) {
            *cell = (font.measure(c, figure), figure);
            *base = first;
            cells.n += 1;
        }
        cells
    }

    /// As [`Line::pop`] leaves the line: its last character gone, or only the second of the two
    /// it was composed from.
    fn pop(&mut self, font: &Font) {
        let Some(last) = self.n.checked_sub(1) else { return };
        match self.base[last].take() {
            Some((c, figure)) => self.at[last] = (font.measure(c, figure), figure),
            None => self.n = last,
        }
    }

    fn fits(&self, baseline: i32) -> bool {
        let cells = &self.at[..self.n];
        let advance = |&(m, figure): &(Metrics, bool)| if figure { self.figure } else { m.advance };
        let mut pen = CENTRE - cells.iter().map(advance).sum::<i32>() / 2;
        let mut ink: Option<(i32, i32, i32, i32)> = None;
        for cell in cells {
            let (m, figure) = *cell;
            let x = if figure { pen + (advance(cell) - m.advance) / 2 } else { pen };
            if m.ink_right > m.ink_left {
                let (l, r) = (x + m.ink_left, x + m.ink_right);
                ink = Some(ink.map_or((l, r, m.ink_top, m.ink_bottom), |(a, b, t, u)| {
                    (a.min(l), b.max(r), t.min(m.ink_top), u.max(m.ink_bottom))
                }));
            }
            pen += advance(cell);
        }
        let Some((ink_left, ink_right, top, bottom)) = ink else {
            return true;
        };
        let chord = narrowest_chord(baseline + top..baseline + bottom) - 2 * MARGIN;
        let left = (W - chord) / 2;
        chord > 0 && ink_left >= left && ink_right <= left + chord
    }
}

pub const MAX_LINES: usize = 14;
/// The most characters of a glass's lines together, which is what laying one out takes memory for.
pub const MAX_GLYPHS: usize = 256;

/// The ink of a dim character, whatever the line's.
pub const DIM: Abgr2222 = Abgr2222::GREY;

/// A line as drawn.
#[derive(Clone, Copy)]
pub struct Placed {
    pub font: Font,
    pub baseline: i32,
    pub across: Across,
    /// Its ink and what is under it; `None` for the pages' own ink on black.
    pub paint: Option<Paint>,
    line: Line,
}

impl PartialEq for Placed {
    fn eq(&self, other: &Self) -> bool {
        self.font.same(&other.font) && self.baseline == other.baseline && self.across == other.across && self.paint == other.paint && self.line == other.line
    }
}

impl Eq for Placed {}

#[allow(clippy::missing_fields_in_debug)]
impl core::fmt::Debug for Placed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Placed")
            .field("face", &self.font.face.px)
            .field("baseline", &self.baseline)
            .field("line", &self.text())
            .finish()
    }
}

impl Placed {
    #[must_use]
    pub fn text(&self) -> &str {
        self.line.as_str()
    }

    /// The panel rows its ink takes.
    #[must_use]
    pub fn ink_rows(&self) -> Range<i32> {
        let rows = ink_rows(&self.font, &self.line);
        self.baseline + rows.start..self.baseline + rows.end
    }

    /// Each character where it is drawn.
    pub fn glyphs(&self) -> impl Iterator<Item = Glyph> + '_ {
        layout(&self.font, &self.line, self.across)
    }

    /// Draws the characters whose ink meets `columns`, each in its [`Tint`] on its paint's ink,
    /// or on `ink` over black without one.
    fn draw<D: DrawTarget<Color = Abgr2222>>(&self, target: &mut D, columns: &Range<i32>, ink: Abgr2222) {
        for g in self.glyphs().filter(|g| g.ink.0 < columns.end && g.ink.1 > columns.start) {
            let (face, c) = self.font.source(g.ch, g.figure);
            let mut buf = [0u8; 4];
            let (ink, ground) = self.paint.map_or((ink, Abgr2222::BLACK), |p| (p.ink, p.ground));
            let style = Style::left(g.tint.on(ink), ground);
            let _ = face.draw(target, c.encode_utf8(&mut buf), g.x, self.baseline, style);
        }
    }
}

/// What is under everything else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ground {
    /// Black inside the blue ring.
    #[default]
    Ringed,
    /// One colour to the round edge.
    Plain(Abgr2222),
}

/// A band of one colour, cut to the round edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fill {
    pub columns: (i32, i32),
    pub rows: (i32, i32),
    pub colour: Abgr2222,
}

pub const MAX_FILLS: usize = 12;

pub type Fills = [Option<Fill>; MAX_FILLS];

/// Equal values draw the same pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glass {
    lines: [Option<Placed>; MAX_LINES],
    n: usize,
    switch: Option<crate::glass::switch::Switch>,
    ground: Ground,
    fills: Fills,
}

impl Default for Glass {
    fn default() -> Self {
        Self::new()
    }
}

impl Glass {
    #[must_use]
    pub const fn new() -> Self {
        Self { lines: [None; MAX_LINES], n: 0, switch: None, ground: Ground::Ringed, fills: [None; MAX_FILLS] }
    }

    /// Nothing on `colour`.
    #[must_use]
    pub const fn plain(colour: Abgr2222) -> Self {
        Self { ground: Ground::Plain(colour), ..Self::new() }
    }

    #[must_use]
    pub const fn ground(&self) -> Ground {
        self.ground
    }

    /// In the order they are drawn, the later over the earlier and the text over them all.
    #[must_use]
    pub const fn fills(&self) -> &Fills {
        &self.fills
    }

    /// `fill` over those before it.
    ///
    /// # Errors
    /// [`Overflow`] past [`MAX_FILLS`], when it is dropped.
    pub fn fill(&mut self, fill: Fill) -> Result<(), Overflow> {
        *self.fills.iter_mut().find(|f| f.is_none()).ok_or(Overflow)? = Some(fill);
        Ok(())
    }

    /// `line` in `font` on `baseline`, placed `across` in `paint`, less the characters at its end
    /// that would leave the columns `room` or come within `margin` of the round edge; one cut
    /// ends in an ellipsis.
    ///
    /// # Errors
    /// [`Overflow`] when a character was dropped.
    pub fn place(&mut self, font: Font, baseline: i32, (across, paint): (Across, Paint), line: &Line, (room, margin): (Range<i32>, i32)) -> Result<(), Overflow> {
        let fits = |line: &Line| within(&font, baseline, across, line, (&room, margin));
        let (mut kept, mut line, mut cut) = (*line, *line, Ok(()));
        while !fits(&line) {
            cut = Err(Overflow);
            kept.pop();
            while kept.as_str().ends_with(' ') {
                kept.pop();
            }
            line = kept;
            if kept.as_str().is_empty() {
                break;
            }
            let _ = line.push_verbatim(if font.face.glyph(ELLIPSIS).is_some() { "\u{2026}" } else { "..." });
        }
        if self.held() + line.as_str().len() > MAX_GLYPHS {
            return Err(Overflow);
        }
        let slot = self.lines.get_mut(self.n).ok_or(Overflow)?;
        *slot = Some(Placed { font, baseline, across, paint: Some(paint), line });
        self.n += 1;
        cut
    }

    /// A switch drawn under the lines.
    pub fn set_switch(&mut self, switch: crate::glass::switch::Switch) {
        self.switch = Some(switch);
    }

    #[must_use]
    pub const fn switch(&self) -> Option<crate::glass::switch::Switch> {
        self.switch
    }

    /// Centres `line` in `font` on `baseline`, less the characters at its end that would not
    /// [`fit`](fits); a line past [`MAX_LINES`] or [`MAX_GLYPHS`] is dropped.
    ///
    /// # Errors
    /// [`Overflow`] when a character was dropped.
    pub fn put(&mut self, font: Font, baseline: i32, line: &Line) -> Result<(), Overflow> {
        let mut line = *line;
        let mut cut = Ok(());
        let mut cells = Cells::of(&font, &line);
        while !cells.fits(baseline) {
            line.pop();
            cells.pop(&font);
            cut = Err(Overflow);
        }
        if self.held() + line.as_str().len() > MAX_GLYPHS {
            return Err(Overflow);
        }
        if let Some(slot) = self.lines.get_mut(self.n) {
            *slot = Some(Placed { font, baseline, across: Across::Panel, paint: None, line });
            self.n += 1;
        }
        cut
    }

    /// At least the characters of its lines.
    fn held(&self) -> usize {
        self.lines().map(|l| l.text().len()).sum()
    }

    pub fn lines(&self) -> impl Iterator<Item = &Placed> + '_ {
        self.lines.iter().flatten()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.n
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// The columns where this glass can differ from `before` over the same background: the ink of
    /// the characters that changed or moved in a line that kept its font, baseline and paint, the ink of
    /// both versions of any other line, the fills that differ, and every column without `before` or
    /// with a different switch or ground.
    #[must_use]
    pub fn changed_columns(&self, before: Option<&Self>) -> [bool; WIDTH as usize] {
        let before = before.filter(|b| b.switch == self.switch);
        crate::glass::scene::Scene::of(self).changed_columns(before.map(crate::glass::scene::Scene::of).as_ref())
    }

    pub fn draw_with(&self, surface: &mut Surface<'_, Abgr2222>, ink: Abgr2222) {
        for i in 0..self.n {
            self.draw_line_with(surface, i, ink);
        }
    }

    /// Nothing for an `i` past the last line.
    pub fn draw_line_with(&self, surface: &mut Surface<'_, Abgr2222>, i: usize, ink: Abgr2222) {
        if let Some(Some(l)) = self.lines.get(i) {
            l.draw(surface, &(0..W), ink);
        }
    }
}

/// The runs of marked columns, cut to at most `widest` columns each, left to right.
pub fn strips(marked: &[bool; WIDTH as usize], widest: usize) -> impl Iterator<Item = Range<i32>> + '_ {
    let widest = widest.max(1);
    let mut x = 0;
    core::iter::from_fn(move || {
        while x < marked.len() && !marked[x] {
            x += 1;
        }
        let start = x;
        while x < marked.len() && marked[x] && x - start < widest {
            x += 1;
        }
        let as_i32 = |v: usize| i32::try_from(v).unwrap_or(W);
        (x > start).then(|| as_i32(start)..as_i32(x))
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use inscribed_disc::geometry::band_chord;

    use super::{fits, ink_rows, Across, layout, narrowest_chord, Font, Line, Metrics, Tint, H, MARGIN, SYMBOLS, W};
    use crate::glass::pages::{ATKINSON, POPPINS};
    use crate::glass::symbols::{symbol, Mark, Shape};

    /// Each half of a split line keeps its own characters' grey and figures.
    #[test]
    fn a_split_keeps_each_halfs_grey_and_figures() {
        let mut line = Line::new();
        // Digits as words, then as a reading's figures.
        line.push_verbatim("12").unwrap();
        line.dimmed(|l| l.push("34", true)).unwrap();
        let (head, tail) = line.split(2).unwrap();
        assert_eq!(head.tints().collect::<std::vec::Vec<_>>(), [Tint::Ink; 2]);
        assert_eq!(tail.tints().collect::<std::vec::Vec<_>>(), [Tint::Dim; 2]);
        assert_eq!(head.chars().collect::<std::vec::Vec<_>>(), [('1', false), ('2', false)]);
        assert_eq!(tail.chars().collect::<std::vec::Vec<_>>(), [('3', true), ('4', true)]);
    }

    /// A symbol no face has is drawn from the symbols, not as a figure dash's minus; a character
    /// neither has stays with the face, which measures it.
    #[test]
    fn a_symbol_the_face_lacks_comes_from_the_symbols() {
        for font in [&POPPINS, &ATKINSON].into_iter().flat_map(|f| [f.words, f.id]) {
            let heart = symbol(Shape::Heart, Mark::Solid);
            assert!(font.face.glyph(heart).is_none());
            let (face, c) = font.source(heart, false);
            assert!(core::ptr::eq(face, &raw const SYMBOLS) && c == heart, "{} px", font.face.px);
            let nowhere = '\u{2400}';
            assert!(font.face.glyph(nowhere).is_none() && SYMBOLS.glyph(nowhere).is_none());
            assert!(core::ptr::eq(font.source(nowhere, false).0, font.face), "{} px", font.face.px);
        }
    }

    #[test]
    fn a_character_measures_as_its_face_measures_it() {
        let fonts = [&POPPINS, &ATKINSON].into_iter().flat_map(|f| [f.words, f.id, f.charge, f.time]);
        for font in fonts {
            for c in (0..0x2400).filter_map(char::from_u32) {
                for figure in [false, true] {
                    let (face, drawn) = font.source(c, figure);
                    let mut buf = [0u8; 4];
                    let want = Metrics::from(face.measure(drawn.encode_utf8(&mut buf)));
                    assert_eq!(font.measure(c, figure), want, "{} px {c:?}", font.face.px);
                }
            }
        }
    }

    /// `fits` as it was, from a full layout every time.
    fn laid_out_fits(font: &Font, baseline: i32, line: &Line) -> bool {
        let Some((l, r)) = layout(font, line, Across::Panel).map(|g| g.ink).filter(|i| i.1 > i.0).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else {
            return true;
        };
        let rows = ink_rows(font, line);
        let chord = band_chord(baseline + rows.start, baseline + rows.end, W, H) - 2 * MARGIN;
        let left = (W - chord) / 2;
        chord > 0 && l >= left && r <= left + chord
    }

    #[test]
    fn a_line_cut_to_fit_is_cut_where_a_full_layout_cuts_it() {
        use crate::l10n::Sink;
        let pieces = ["W", "i", "e\u{301}", "\u{2012}", " ", "Ångström", "m", "\u{301}", "%", ":"];
        let mut seed = 0x9E37_79B9_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let fonts = [&POPPINS, &ATKINSON].into_iter().flat_map(|f| [f.words, f.id, f.charge, f.time]);
        for font in fonts {
            for _ in 0..300 {
                let mut line = Line::new();
                // Counted, not open-ended: a line that never grows ends the test rather than hanging it.
                for _ in 0..28 {
                    let r = next();
                    let pushed = if r % 4 == 0 { line.number(r % 10_000) } else { line.push_verbatim(pieces[(r as usize / 4) % pieces.len()]) };
                    if pushed.is_err() || line.as_str().len() >= 28 {
                        break;
                    }
                }
                let baseline = i32::try_from(next() % 260).unwrap() - 10;
                let mut want = line;
                for _ in 0..=line.as_str().len() {
                    if laid_out_fits(&font, baseline, &want) {
                        break;
                    }
                    want.pop();
                }
                assert!(laid_out_fits(&font, baseline, &want), "{} px at {baseline}: {:?} never fits", font.face.px, line.as_str());
                let mut glass = super::Glass::new();
                let _ = glass.put(font, baseline, &line);
                let got = glass.lines().next().unwrap().text();
                assert_eq!(got, want.as_str(), "{} px at {baseline}: {:?}", font.face.px, line.as_str());
                assert_eq!(fits(&font, baseline, &line), laid_out_fits(&font, baseline, &line));
            }
        }
    }

    #[test]
    fn a_split_line_keeps_its_figures_and_grey_on_each_side() {
        use crate::l10n::Sink;
        let mut line = Line::new();
        line.push_verbatim("é ").unwrap();
        line.dimmed(|l| l.number(42)).unwrap();
        line.push_verbatim(" x").unwrap();
        assert_eq!(line.split(0), None);
        assert_eq!(line.split(1), None, "inside a character");
        assert_eq!(line.split(line.as_str().len()), None);
        let (head, tail) = line.split(4).unwrap();
        assert_eq!((head.as_str(), tail.as_str()), ("é 4", "2 x"));
        assert_eq!(head.chars().collect::<std::vec::Vec<_>>(), [('é', false), (' ', false), ('4', true)]);
        assert_eq!(head.tints().collect::<std::vec::Vec<_>>(), [Tint::Ink, Tint::Ink, Tint::Dim]);
        assert_eq!(tail.chars().collect::<std::vec::Vec<_>>(), [('2', true), (' ', false), ('x', false)]);
        assert_eq!(tail.tints().collect::<std::vec::Vec<_>>(), [Tint::Dim, Tint::Ink, Tint::Ink]);
        let mut popped = line;
        popped.pop();
        popped.pop();
        popped.pop();
        assert_eq!(popped.tints().collect::<std::vec::Vec<_>>(), [Tint::Ink, Tint::Ink, Tint::Dim]);
        popped.push_verbatim("9").unwrap();
        assert_eq!(popped.tints().last(), Some(Tint::Ink), "a popped character's grey goes with it");
    }

    /// [`Tint::ALL`] is in the order of the bits that hold each.
    #[test]
    fn every_tint_reads_back_as_written() {
        for (i, tint) in Tint::ALL.into_iter().enumerate() {
            assert_eq!(tint as usize, i);
            let mut line = Line::new();
            line.tinted(tint, |l| l.push_verbatim("é")).unwrap();
            assert_eq!(line.tints().collect::<std::vec::Vec<_>>(), [tint]);
        }
    }

    #[test]
    fn the_narrowest_chord_is_the_band_chord() {
        for y0 in -20..H + 20 {
            for y1 in y0 - 2..H + 20 {
                assert_eq!(narrowest_chord(y0..y1), band_chord(y0, y1, W, H), "{y0}..{y1}");
            }
        }
    }
}
