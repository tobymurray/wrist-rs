//! The layout a [`Sheet`]'s screens share: one strip, one text edge, a few sizes of type and one gap, so
//! that nothing jumps from one screen to the next.
//!
//! Select and Back sit beside the strip: at its head what Select does, at its foot what Back does
//! where that is special. Worn with them on the left the strip and the text's edge mirror.

use core::ops::Range;

use incised_text::faces as shared;
use wrist_logic::pages::LogicalButton;
use wrist_logic::tuning::{TextSize, Tuning};
use wrist_logic::workout::route::{Sketch, WIDE};
use wrist_logic::wear::{PhysicalButton, WearOrientation};

use crate::glass::art::{Art, Trace};
use crate::glass::icons::{self, Icon};
use crate::glass::pages::Short;
use crate::glass::scheme::{self, Paint, Place, Scheme};
use crate::glass::text::{ink_width, ink_rows, within, Across, Fill, Font, Glass, Line, Overflow};
use crate::glass::{faces, HEIGHT, WIDTH};
use crate::l10n::{Locale, Msg, Sink};

/// The line over a figure's band, by its baseline.
pub const OVER: i32 = 60;

#[allow(clippy::cast_possible_wrap)]
const W: i32 = WIDTH as i32;
#[allow(clippy::cast_possible_wrap)]
const H: i32 = HEIGHT as i32;

/// The strip's width, from the round edge.
pub const STRIP: i32 = 52;
/// From the strip to the text's edge.
pub const EDGE: i32 = 14;
/// From the text's edge to a heading led by an arrow, with the strip on the left.
pub const LED: i32 = 6;
/// From the strip's inner side to the middle of all it holds: the glass narrows at its head and
/// foot, so its own middle would be off to one side there.
pub const AXIS: i32 = 20;
/// The least from the round edge to any ink.
pub const MARGIN: i32 = 5;
/// The same on the strip, which is narrow.
const STRIP_MARGIN: i32 = 3;
/// Between a figure, its caption and what follows.
pub const GAP: i32 = 14;
/// The middle of what the strip says of Select, and of Back.
pub const SELECT_ROW: i32 = 72;
pub const BACK_ROW: i32 = H - SELECT_ROW;
/// A level's thickness.
pub const BAR: i32 = 12;

/// One or two digits that are the whole of a screen.
pub const HUGE: Font = Font::new(&faces::ATKINSON_EXTRABOLD_104_FIGURES);
/// The same with three digits, or with more beside them.
pub const LARGE: Font = Font::new(&faces::ATKINSON_EXTRABOLD_76_FIGURES);
/// A time.
pub const CLOCK: Font = Font::new(&faces::ATKINSON_EXTRABOLD_54_CLOCK);
/// A second figure, in the narrower rows over and under the first.
pub const SECOND: Font = Font::new(&faces::ATKINSON_EXTRABOLD_40_CLOCK);
/// Words, for a wearer who asked for large ones.
pub const BIG: Font = Font::new(&faces::ATKINSON_EXTRABOLD_35_ASCII);
/// Words, and the least for anything read while moving.
pub const TITLE: Font = Font { face: &shared::ATKINSON_BOLD_28_LATIN, figures: &shared::ATKINSON_BOLD_28_FIGURES };
/// Words beside a larger line, and those too long for [`TITLE`].
pub const NEAR: Font = Font::new(&shared::ATKINSON_BOLD_23_LATIN);
/// The least for anything.
pub const SMALL: Font = Font::new(&shared::ATKINSON_BOLD_20_ASCII);
/// Every size, the largest first.
pub const FONTS: [Font; 8] = [HUGE, LARGE, CLOCK, SECOND, BIG, TITLE, NEAR, SMALL];

/// The side Select and Back are on, as the wearer sees the watch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Right,
    Left,
}

impl Side {
    #[must_use]
    pub fn worn(worn: WearOrientation) -> Self {
        match worn.drawn_for(LogicalButton::Select) {
            PhysicalButton::TopLeft | PhysicalButton::BottomLeft => Self::Left,
            PhysicalButton::TopRight | PhysicalButton::BottomRight => Self::Right,
        }
    }
}

/// How a screen looks, whatever it shows.
#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub scheme: Scheme,
    pub side: Side,
    pub locale: &'a Locale,
    /// Back goes to a page under this one, which its heading's arrow says, and not to the face.
    pub under: bool,
    /// Words a size larger where there is room.
    pub large: bool,
}

impl<'a> Look<'a> {
    /// The default, with Select and Back on `side`.
    #[must_use]
    pub const fn new(side: Side, locale: &'a Locale) -> Self {
        Self { scheme: scheme::CORAL, side, locale, under: false, large: false }
    }

    /// The wearer's.
    #[must_use]
    pub fn of(tuning: &Tuning, side: Side, locale: &'a Locale) -> Self {
        let large = match tuning.text() {
            TextSize::Normal => false,
            TextSize::Large => true,
        };
        Self { scheme: Scheme::of(tuning), large, ..Self::new(side, locale) }
    }

    /// `font`, or for large text the size over it; figures have none.
    #[must_use]
    pub fn sized(&self, font: Font) -> Font {
        const WORDS: [Font; 4] = [SMALL, NEAR, TITLE, BIG];
        let over = WORDS.iter().position(|f| f.same(&font)).and_then(|at| WORDS.get(at + 1));
        over.copied().filter(|_| self.large).unwrap_or(font)
    }
}

/// A screen being laid out.
pub struct Sheet<'a> {
    pub look: Look<'a>,
    /// The ground, and what is written on it.
    paint: Paint,
    /// Without a strip, the whole disc free.
    whole: bool,
    glass: Glass,
    short: Short,
    n: u8,
}

/// A line, and whether all of it was pushed.
type Pushed = (Line, Result<(), Overflow>);

fn pushed(f: impl FnOnce(&mut Line) -> Result<(), Overflow>) -> Pushed {
    let mut line = Line::new();
    let pushed = f(&mut line);
    (line, pushed)
}

/// The height of a digit.
#[must_use]
pub fn tall(font: Font) -> i32 {
    font.figures.glyph('0').map_or(0, |n| i32::from(n.h))
}

impl<'a> Sheet<'a> {
    #[must_use]
    pub const fn new(look: Look<'a>) -> Self {
        Self { look, paint: look.scheme.base, whole: false, glass: Glass::plain(look.scheme.base.ground), short: 0, n: 0 }
    }

    /// A screen over all others: the whole disc in `paint`, without a strip.
    #[must_use]
    pub const fn over(look: Look<'a>, paint: Paint) -> Self {
        Self { look, paint, whole: true, glass: Glass::plain(paint.ground), short: 0, n: 0 }
    }

    /// What was laid out, and which of its lines were cut.
    #[must_use]
    pub const fn done(self) -> (Glass, Short) {
        (self.glass, self.short)
    }

    #[must_use]
    pub const fn base(&self) -> Paint {
        self.paint
    }

    /// The columns beside the strip.
    #[must_use]
    pub const fn free(&self) -> Range<i32> {
        match self.look.side {
            _ if self.whole => 0..W,
            Side::Right => 0..W - STRIP,
            Side::Left => STRIP..W,
        }
    }

    /// The columns from the text's edge to a little inside the panel's other side.
    #[must_use]
    pub const fn measure(&self) -> Range<i32> {
        match self.look.side {
            Side::Right => 2 * EDGE - MARGIN..W - STRIP - EDGE,
            Side::Left => STRIP + EDGE..W - 2 * EDGE + MARGIN,
        }
    }

    /// The edge text lines up on.
    #[must_use]
    pub const fn edge(&self) -> Across {
        match self.look.side {
            Side::Right => Across::To(W - STRIP - EDGE),
            Side::Left => Across::From(STRIP + EDGE),
        }
    }

    /// The middle of all that is on the strip.
    #[must_use]
    pub const fn axis(&self) -> i32 {
        match self.look.side {
            Side::Right => W - STRIP + AXIS,
            Side::Left => STRIP - AXIS,
        }
    }

    /// Where text at `across` may be: the strip for what is on its axis, else beside it; and how far
    /// from the round edge.
    fn room(&self, across: Across) -> (Range<i32>, i32) {
        let free = self.free();
        match across {
            Across::Middle(x) if !free.contains(&x) => (if free.start == 0 { free.end + STRIP_MARGIN - 1..W } else { 0..free.start + 1 - STRIP_MARGIN }, STRIP_MARGIN),
            _ => (free, MARGIN),
        }
    }

    /// The text `f` pushes fits whole on `baseline`.
    pub fn fits(&self, font: Font, baseline: i32, across: Across, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) -> bool {
        self.takes(font, baseline, across, &pushed(f))
    }

    fn takes(&self, font: Font, baseline: i32, across: Across, (line, pushed): &Pushed) -> bool {
        let (room, margin) = self.room(across);
        // Words with a letter the largest lack are a size smaller.
        let whole = |c: char| font.figures.glyph(c).is_some() || !font.same(&BIG);
        pushed.is_ok() && line.as_str().chars().all(whole) && within(&font, baseline, across, line, (&room, margin))
    }

    /// The middle for text `wide` on the strip: its axis, or as far past it as keeps wide text off the
    /// strip's edge.
    #[must_use]
    pub fn beside_axis(&self, wide: i32) -> i32 {
        let past = (wide.midpoint(1) + STRIP_MARGIN - 1 - AXIS).max(0);
        if self.look.side == Side::Right { self.axis() + past } else { self.axis() - past }
    }

    pub fn band(&mut self, columns: Range<i32>, rows: Range<i32>, paint: Paint) {
        let _ = self.glass.fill(Fill { columns: (columns.start, columns.end), rows: (rows.start, rows.end), colour: paint.ground });
    }

    // Each of these does its work in a function that takes no closure, so that it is compiled once.

    /// The line `f` pushes, on `baseline`.
    pub fn line(&mut self, font: Font, baseline: i32, how: (Across, Paint), f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        self.put_sized(font, |_| baseline, how, &pushed(f));
    }

    /// `line` in the size over `font` for large text, where it fits, else in `font`.
    fn put_sized(&mut self, font: Font, baseline: impl Fn(Font) -> i32, how: (Across, Paint), line: &Pushed) {
        let large = self.look.sized(font);
        let font = if self.look.large && self.takes(large, baseline(large), how.0, line) { large } else { font };
        self.put(font, baseline(font), how, line);
    }

    fn put(&mut self, font: Font, baseline: i32, (across, paint): (Across, Paint), (line, pushed): &Pushed) {
        let placed = self.glass.place(font, baseline, (across, paint), line, self.room(across));
        if pushed.and(placed).is_err() {
            self.short |= 1 << self.n.min(7);
        }
        self.n += 1;
    }

    /// [`Sheet::line`] with its ink's middle on row `middle`.
    pub fn centred(&mut self, font: Font, middle: i32, how: (Across, Paint), f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        let line = pushed(f);
        let baseline = |font| {
            let rows = ink_rows(&font, &line.0);
            middle - i32::midpoint(rows.start, rows.end)
        };
        self.put_sized(font, baseline, how, &line);
    }

    /// [`Sheet::centred`] on the strip.
    pub fn on_strip(&mut self, font: Font, middle: i32, paint: Paint, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        let line = pushed(f);
        let (rows, wide) = (ink_rows(&font, &line.0), ink_width(&font, &line.0));
        let across = Across::Middle(self.beside_axis(wide));
        self.put(font, middle - i32::midpoint(rows.start, rows.end), (across, paint), &line);
    }

    pub fn icon(&mut self, icon: Icon, (x, y): (i32, i32), paint: Paint) {
        self.centred(icons::FONT, y, (Across::Middle(x), paint), |l| l.push_verbatim(icon.char().encode_utf8(&mut [0; 4])));
    }

    /// `icon`, then the line `f` pushes a little after it, the two on the text's edge.
    pub fn marked(&mut self, icon: Icon, font: Font, baseline: i32, paint: Paint, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        self.put_marked(icon, font, baseline, paint, &pushed(f));
    }

    fn put_marked(&mut self, icon: Icon, font: Font, baseline: i32, paint: Paint, line: &Pushed) {
        const APART: i32 = 8;
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        const ICON: i32 = icons::SIZE as i32;
        let rows = ink_rows(&font, &line.0);
        let (icon_x, across) = match self.edge() {
            Across::From(x) => (x + ICON / 2, Across::From(x + ICON + APART)),
            across @ Across::To(x) => (x - ink_width(&font, &line.0) - APART - ICON / 2, across),
            across => (0, across),
        };
        self.icon(icon, (icon_x, baseline + i32::midpoint(rows.start, rows.end)), paint);
        self.put(font, baseline, (across, paint), line);
    }

    /// The line `f` pushes, on the text's edge, in the first of `fonts` it fits in, else the last.
    pub fn fitted(&mut self, fonts: &[Font], baseline: i32, paint: Paint, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        self.put_fitted(fonts, &|_| baseline, paint, &pushed(f));
    }

    /// [`Sheet::fitted`], its baseline by the font it is in.
    pub fn fitted_on(&mut self, fonts: &[Font], baseline: impl Fn(Font) -> i32, paint: Paint, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        self.put_fitted(fonts, &baseline, paint, &pushed(f));
    }

    fn put_fitted(&mut self, fonts: &[Font], baseline: &dyn Fn(Font) -> i32, paint: Paint, line: &Pushed) {
        let edge = self.edge();
        let first = fonts.first().filter(|_| self.look.large).map(|&font| self.look.sized(font));
        let font = first.iter().chain(fonts).find(|&&font| self.takes(font, baseline(font), edge, line)).or(fonts.last()).copied().unwrap_or(SMALL);
        self.put(font, baseline(font), (edge, paint), line);
    }

    /// The heading `f` pushes, on the text's edge, after an arrow where a page is under this one
    /// ([`Look::under`]): with the strip on the left, the arrow goes between the two and
    /// the heading [`LED`] past the edge, as the round edge leaves the arrow no room to be further.
    pub fn headed(&mut self, font: Font, baseline: i32, paint: Paint, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        self.put_headed(font, baseline, paint, &pushed(f));
    }

    fn put_headed(&mut self, font: Font, baseline: i32, paint: Paint, line: &Pushed) {
        /// From the text's ink to the arrow's middle, far enough that the two are not read as one
        /// word, and that over the baseline, whatever the letters.
        const BESIDE: i32 = 14;
        const OVER: i32 = 7;
        /// The furthest left the round edge leaves the arrow's middle: a long heading is nearer it.
        const LEAST: i32 = 58;
        let mut across = self.edge();
        if self.look.under {
            let wide = ink_width(&font, &line.0);
            let x = match across {
                Across::From(x) => {
                    across = Across::From(x + LED);
                    x + LED - BESIDE
                }
                Across::To(x) => (x - wide - BESIDE).max(LEAST),
                Across::Middle(_) => 0,
            };
            self.icon(Icon::Under, (x, baseline - OVER), paint);
        }
        self.put(font, baseline, (across, paint), line);
    }

    /// The line `over` pushes, and under it the figure `f` pushes, large on a band with what it
    /// counts.
    pub fn figure(&mut self, over: impl FnOnce(&mut Line) -> Result<(), Overflow>, f: impl FnOnce(&mut Line) -> Result<(), Overflow>, caption: Msg) {
        self.fitted(&[TITLE, NEAR, SMALL], OVER, self.paint, over);
        self.put_figure(&[LARGE], &pushed(f), caption, (74..166, 156));
    }

    /// The figure `f` pushes in the first of `fonts` it fits in, on a band with what it counts.
    pub fn figure_band(&mut self, fonts: &[Font], f: impl FnOnce(&mut Line) -> Result<(), Overflow>, caption: Msg) {
        self.put_figure(fonts, &pushed(f), caption, (74..166, 156));
    }

    /// On the rows `band`, what it counts on the baseline `under`.
    fn put_figure(&mut self, fonts: &[Font], figure: &Pushed, caption: Msg, (band, under): (Range<i32>, i32)) {
        /// A smaller figure stands as far from the band's edge above as the largest does.
        fn baseline(font: Font) -> i32 {
            const FIGURE: i32 = 134;
            FIGURE - (tall(LARGE) - tall(font)) / 2
        }
        let (paint, locale) = (self.paint.reversed(), self.look.locale);
        self.band(self.free(), band, paint);
        self.put_fitted(fonts, &baseline, paint, figure);
        self.fitted(&[SMALL], under, paint, |l| locale.message(l, caption));
    }

    /// `art` over the bands and under the lines.
    pub const fn art(&mut self, art: Art) {
        self.glass.put_art(art);
    }

    /// `sketch` from row `top` down, on the text's edge, over the bands and under the lines.
    pub fn trace(&mut self, sketch: Sketch, top: i32, paint: Paint) {
        let left = self.beside_edge(WIDE.into());
        self.art(Art::Trace(Trace { sketch, at: (left, top), colour: paint.ink }));
    }

    /// The first column of something `wide` that starts or ends at the text's edge.
    #[must_use]
    pub const fn beside_edge(&self, wide: i32) -> i32 {
        match self.edge() {
            Across::From(x) => x,
            Across::To(x) => x - wide,
            Across::Middle(_) => self.measure().start,
        }
    }

    /// The strip in `place`'s colour: what Select does, the screen's place among how many, and what
    /// Back does.
    pub fn strip(&mut self, place: Place, select: Option<Icon>, at: Option<(usize, usize)>, back: Option<Icon>) {
        const RULE: i32 = 24;
        let paint = self.look.scheme.place(place);
        let columns = match self.look.side {
            Side::Right => W - STRIP..W,
            Side::Left => 0..STRIP,
        };
        self.band(columns, 0..H, paint);
        let x = self.axis();
        if let Some(icon) = select {
            self.icon(icon, (x, SELECT_ROW), paint);
        }
        if let Some(icon) = back {
            self.icon(icon, (x, BACK_ROW), paint);
        }
        let Some((at, of)) = at.filter(|&(_, of)| of > 1) else { return };
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let on_axis = (Across::Middle(x), paint);
        self.centred(TITLE, H / 2 - 16, on_axis, |l| l.number(count(at).saturating_add(1)));
        self.band(x - RULE / 2..x + RULE / 2, H / 2 - 1..H / 2 + 1, paint.reversed());
        self.centred(SMALL, H / 2 + 14, on_axis, |l| l.number(count(of)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l10n::EN_GB;

    /// Beside the strip and on it, a page worn on the left has the room of one worn on the right.
    #[test]
    fn the_room_for_text_mirrors() {
        let [right, left] = [Side::Right, Side::Left].map(|side| Sheet::new(Look::new(side, &EN_GB)));
        for (r, l) in [(right.edge(), left.edge()), (Across::Middle(right.axis()), Across::Middle(left.axis()))] {
            let ((r, margin), (l, same)) = (right.room(r), left.room(l));
            assert_eq!((W - l.end..W - l.start, same), (r, margin));
        }
    }

    #[test]
    fn a_line_is_as_large_as_fits() {
        let font = |text: &str| {
            let mut sheet = Sheet::new(Look::new(Side::Right, &EN_GB));
            let paint = sheet.base();
            sheet.fitted(&[TITLE, NEAR, SMALL], 130, paint, |l| l.push_verbatim(text));
            let (glass, short) = sheet.done();
            let px = glass.lines().next().unwrap().font.face.px;
            (px, short)
        };
        let [title, near, small] = [TITLE, NEAR, SMALL].map(|f| f.face.px);
        assert_eq!(font("squash"), (title, 0));
        assert_eq!(font("indoor rowing"), (near, 0));
        assert_eq!(font("indoor volleyball"), (small, 0));
        assert_eq!(font("indoor beach volleyball").0, small);
    }
}
