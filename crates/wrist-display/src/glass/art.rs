//! What is drawn from numbers and not from glyphs: a route, the sun's way across the sky and a
//! clock's dial and hands.

use core::ops::Range;

use incised_text::Ink;
use inscribed_disc::Abgr2222;
use wrist_logic::workout::route::Sketch;

use crate::glass::blit;
use crate::glass::scheme::Paint;
use crate::glass::{HEIGHT, WIDTH};

/// A route's line, `at` its picture's top left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trace {
    pub sketch: Sketch,
    pub at: (i32, i32),
    pub colour: Abgr2222,
}

/// The sun or the moon on its way, over the line `horizon`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sky {
    /// Minutes since midnight.
    pub minute: u16,
    pub horizon: i32,
    /// It keeps under this row.
    pub top: i32,
    pub paint: Paint,
    pub sun: Abgr2222,
}

/// A dial filling the glass, its hands at `minute` of the day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dial {
    /// `None` with the clock not set: no hands.
    pub minute: Option<u16>,
    /// It is drawn from this row down.
    pub top: i32,
    pub paint: Paint,
    pub hub: Abgr2222,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "a glass has one")]
pub enum Art {
    Trace(Trace),
    Sky(Sky),
    Dial(Dial),
}

const W: i32 = WIDTH.cast_signed();
const H: i32 = HEIGHT.cast_signed();
const MIDDLE: f32 = 119.5;

/// When the sun is up, in minutes, whatever the season: the watch does not know where it is.
const RISES: u16 = 6 * 60;
const SETS: u16 = 20 * 60;
const DAY: u16 = 24 * 60;
/// The way's columns and its height over the horizon.
const WAY: (f32, f32) = (30.0, 209.0);
const RISE: f32 = 60.0;
const SUN: f32 = 13.0;
const MOON: f32 = 12.0;
/// Clear around either, of the way behind it.
const CLEAR: f32 = 5.0;

/// How long a hand is, and half its width.
const HOUR: (f32, f32) = (62.0, 7.0);
const MINUTE: (f32, f32) = (100.0, 4.5);
/// The ring of ground around a hand and the hub's two discs.
const RIM: f32 = 2.5;
const HUB: f32 = 10.0;
const PIN: f32 = 4.5;

impl Sky {
    /// Whether the sun is up, and how far along its way it or the moon is.
    fn along(&self) -> (bool, f32) {
        let (from, over, up) = if (RISES..SETS).contains(&self.minute) { (RISES, SETS - RISES, true) } else { (SETS, DAY - SETS + RISES, false) };
        let since = (self.minute + DAY - from) % DAY;
        (up, f32::from(since) / f32::from(over))
    }

    #[allow(clippy::cast_precision_loss, reason = "a row of the glass")]
    fn way(&self, q: f32) -> (f32, f32) {
        let rise = RISE.min((self.horizon - self.top) as f32 - 2.0 * SUN + 8.0);
        (WAY.0 + (WAY.1 - WAY.0) * q, self.horizon as f32 - 2.0 - rise * 4.0 * q * (1.0 - q))
    }

    fn covers(&self) -> (Range<i32>, Range<i32>) {
        let (x, y) = self.way(self.along().1);
        around((x, y), SUN + CLEAR + 1.0)
    }
}

/// The hour hand's direction, `halves` half degrees from the top: that of the last whole minute
/// mark, turned by the rest.
fn half_degrees(halves: u16) -> Turn {
    const OVER: [Turn; 12] = [(0.0, 1.0), (0.008_726_54, 0.999_961_9), (0.017_452_41, 0.999_847_7), (0.026_176_95, 0.999_657_33), (0.034_899_5, 0.999_390_84), (0.043_619_39, 0.999_048_23), (0.052_335_96, 0.998_629_5), (0.061_048_54, 0.998_134_8), (0.069_756_47, 0.997_564_1), (0.078_459_1, 0.996_917_3), (0.087_155_74, 0.996_194_7), (0.095_845_75, 0.995_396_2)];
    #[allow(clippy::cast_possible_truncation, reason = "a day's minutes at most")]
    let ((sin, cos), (s, c)) = (turn((halves / 12) as u8), OVER[usize::from(halves % 12)]);
    (sin * c + cos * s, cos * c - sin * s)
}

/// The sine and cosine of a direction from the top.
type Turn = (f32, f32);

/// Those of each minute.
fn turn(minute: u8) -> Turn {
    const SINES: [f32; 16] = [0.0, 0.104_528_5, 0.207_911_7, 0.309_017, 0.406_736_6, 0.5, 0.587_785_3, 0.669_130_6, 0.743_144_8, 0.809_017, 0.866_025_4, 0.913_545_5, 0.951_056_5, 0.978_147_6, 0.994_521_9, 1.0];
    let sine = |n: u8| {
        let at = |n: u8| SINES[usize::from(n)];
        match n % 60 {
            n @ 0..15 => at(n),
            n @ 15..30 => at(30 - n),
            n @ 30..45 => -at(n - 30),
            n => -at(60 - n),
        }
    };
    (sine(minute), sine(minute + 15))
}

/// The point `long` from the dial's middle.
fn end((sin, cos): Turn, long: f32) -> (f32, f32) {
    (MIDDLE + long * sin, MIDDLE - long * cos)
}

impl Dial {
    /// Which way each hand points, and how far, the hour's first.
    fn turns(&self) -> impl Iterator<Item = (Turn, (f32, f32))> {
        let turns = self.minute.map(|m| {
            [half_degrees(m), turn((m % 60) as u8)]
        });
        turns.into_iter().flatten().zip([HOUR, MINUTE])
    }

    /// Where the hands can draw.
    fn covers(&self) -> (Range<i32>, Range<i32>) {
        let mut out = around((MIDDLE, MIDDLE), HUB + 1.0);
        for (turn, (long, half)) in self.turns() {
            let tip = around(end(turn, long), half + RIM + 1.0);
            out = (join(out.0, tip.0), join(out.1, tip.1));
        }
        out
    }

    /// The place furthest from both hands, of those about half way to the edge at 6, 3, 9 and 12
    /// o'clock, `taken` left out.
    #[must_use]
    pub fn clear_of_the_hands(&self, taken: Option<(i32, i32)>) -> (i32, i32) {
        const PLACES: [((i32, i32), Turn); 4] = [((120, 176), (0.0, -1.0)), ((170, 120), (1.0, 0.0)), ((70, 120), (-1.0, 0.0)), ((120, 64), (0.0, 1.0))];
        // The cosine between it and the hand nearer to it.
        let near = |(sin, cos): Turn| self.turns().map(|((s, c), _)| sin * s + cos * c).fold(-1.0, f32::max);
        let mut best = (PLACES[0].0, 2.0);
        for (place, way) in PLACES.into_iter().filter(|&(place, _)| Some(place) != taken) {
            // The first of two as good, whatever the last digit of a sine says.
            if near(way) < best.1 - 0.001 {
                best = (place, near(way));
            }
        }
        best.0
    }
}

fn join(a: Range<i32>, b: Range<i32>) -> Range<i32> {
    a.start.min(b.start)..a.end.max(b.end)
}

/// By casts, which the FPU does.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, reason = "within the glass")]
fn around((x, y): (f32, f32), by: f32) -> (Range<i32>, Range<i32>) {
    let floor = |v: f32| v as i32 - i32::from((v as i32) as f32 > v);
    let span = |v: f32| floor(v - by)..1 - floor(-v - by);
    (span(x), span(y))
}

impl Art {
    /// A route of no points.
    pub const NOTHING: Self = Self::Trace(Trace { sketch: Sketch::EMPTY, at: (0, 0), colour: Abgr2222(0) });

    /// Columns and rows that hold all on which it differs from `before`.
    #[must_use]
    pub fn moved(&self, before: &Self) -> [(Range<i32>, Range<i32>); 2] {
        match (self, before) {
            (Self::Sky(a), Self::Sky(b)) if (a.paint, a.sun, a.horizon, a.top) == (b.paint, b.sun, b.horizon, b.top) => [a.covers(), b.covers()],
            (Self::Dial(a), Self::Dial(b)) if (a.paint, a.hub, a.top) == (b.paint, b.hub, b.top) => [a.covers(), b.covers()],
            _ => [self.covered(), before.covered()],
        }
    }

    /// The columns and rows it can draw on.
    #[must_use]
    pub fn covered(&self) -> (Range<i32>, Range<i32>) {
        match self {
            Self::Trace(t) => blit::covered(t),
            Self::Sky(s) => (0..W, s.top..s.horizon),
            Self::Dial(d) => (0..W, d.top..H),
        }
    }

    /// The part of it on `rows` and `columns`.
    pub fn draw(&self, fb: &mut [u8], rows: &Range<i32>, columns: &Range<i32>) {
        let top = match self {
            Self::Trace(_) => 0,
            Self::Sky(s) => s.top,
            Self::Dial(d) => d.top,
        };
        let rows = &(rows.start.max(top)..rows.end);
        let on = |(x, y): (Range<i32>, Range<i32>)| (x.start.max(columns.start)..x.end.min(columns.end), y.start.max(rows.start)..y.end.min(rows.end));
        match self {
            Self::Trace(t) => blit::trace(fb, t, rows, columns),
            Self::Sky(s) => sky(fb, s, &on),
            Self::Dial(d) => dial(fb, d, &on),
        }
    }
}

type On<'a> = dyn Fn((Range<i32>, Range<i32>)) -> (Range<i32>, Range<i32>) + 'a;

/// `colour` over `ground` where `inside` is how far into the shape a pixel's middle is: whole from
/// half a pixel in, and in steps across its edge. `across`: the columns of a row it can be in.
fn shape(fb: &mut [u8], (x, y): (Range<i32>, Range<i32>), (colour, ground): (Abgr2222, Abgr2222), across: impl Fn(i32, &Range<i32>) -> Range<i32>, inside: impl Fn(f32, f32) -> f32) {
    let steps = [None, Some(colour.shade(ground, 1)), Some(colour.shade(ground, 2)), Some(colour)];
    for row in y {
        let (out, lit) = blit::row(fb, row, across(row, &x));
        for (col, out) in lit.zip(out) {
            #[allow(clippy::cast_precision_loss, reason = "within the glass")]
            let covered = inside(col as f32, row as f32) + 0.5;
            if covered <= 0.0 {
                continue;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0 to 3")]
            if let Some(Some(c)) = steps.get((covered.clamp(0.0, 1.0) * 3.0 + 0.5) as usize) {
                *out = c.0;
            }
        }
    }
}

/// [`shape`] with [`RIM`] of the ground around it.
fn rimmed(fb: &mut [u8], area: (Range<i32>, Range<i32>), (colour, ground): (Abgr2222, Abgr2222), across: impl Fn(i32, &Range<i32>) -> Range<i32>, inside: impl Fn(f32, f32) -> f32) {
    let steps = [ground, colour.shade(ground, 1), colour.shade(ground, 2), colour];
    for row in area.1 {
        let (out, lit) = blit::row(fb, row, across(row, &area.0));
        for (col, out) in lit.zip(out) {
            #[allow(clippy::cast_precision_loss, reason = "within the glass")]
            let covered = inside(col as f32, row as f32) + 0.5;
            if covered >= 1.0 {
                *out = colour.0;
            } else if covered > -RIM {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0 to 3")]
                let step = (covered.max(0.0) * 3.0 + 0.5) as usize;
                *out = steps[step.min(3)].0;
            }
        }
    }
}

/// The columns of `row` in which a bar along `turn` can be, `half` either side of its middle and
/// what is drawn round it: a hand's box is mostly not the hand.
fn beside((sin, cos): Turn, half: f32) -> impl Fn(i32, &Range<i32>) -> Range<i32> {
    // Nearly level, it is on all of a row.
    let slope = (cos.abs() > 0.02).then(|| (sin / cos, half / cos.abs()));
    move |row, columns| {
        let Some((slope, reach)) = slope else { return columns.clone() };
        #[allow(clippy::cast_precision_loss, reason = "within the glass")]
        let middle = MIDDLE - (row as f32 - MIDDLE) * slope;
        #[allow(clippy::cast_possible_truncation, reason = "at most the glass times fifty")]
        let (from, to) = ((middle - reach) as i32 - 1, (middle + reach) as i32 + 2);
        from.max(columns.start)..to.min(columns.end)
    }
}

/// All of a row, for what fills its box.
fn whole(_: i32, columns: &Range<i32>) -> Range<i32> {
    columns.clone()
}

/// How far into a disc: right near its edge, where it matters.
fn in_disc(centre: (f32, f32), r: f32) -> impl Fn(f32, f32) -> f32 {
    let per = 0.5 / r;
    move |x, y| {
        let (dx, dy) = (x - centre.0, y - centre.1);
        (r * r - dx * dx - dy * dy) * per
    }
}

/// How far into a bar from the dial's middle, `from..to` along `turn` and `half` either side.
fn in_bar((sin, cos): Turn, (from, to): (f32, f32), half: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let (dx, dy) = (x - MIDDLE, y - MIDDLE);
        let (along, across) = (dx * sin - dy * cos, dx * cos + dy * sin);
        (along - from).min(to - along).min(half - across.abs())
    }
}

fn sky(fb: &mut [u8], sky: &Sky, on: &On) {
    const DOTS: u8 = 23;
    let Paint { ink, ground } = sky.paint;
    let (up, along) = sky.along();
    let at = sky.way(along);
    let r = if up { SUN } else { MOON };
    for dot in 0..DOTS {
        let way = sky.way(f32::from(dot) / f32::from(DOTS - 1));
        if in_disc(at, r + CLEAR)(way.0, way.1) < 0.0 {
            shape(fb, on(around(way, 2.0)), (ink, ground), whole, in_disc(way, 1.5));
        }
    }
    let near = || {
        let (x, y) = on(around(at, r + 1.0));
        (x, y.start..y.end.min(sky.horizon))
    };
    if up {
        shape(fb, near(), (sky.sun, ground), whole, in_disc(at, r));
    } else {
        let (full, bite) = (in_disc(at, r), in_disc((at.0 + 6.0, at.1 - 4.0), r - 1.0));
        shape(fb, near(), (ink, ground), whole, |x, y| full(x, y).min(-bite(x, y)));
    }
}

fn dial(fb: &mut [u8], d: &Dial, on: &On) {
    let Paint { ink, ground } = d.paint;
    let strip = on((0..W, 0..H)).0;
    #[allow(clippy::cast_precision_loss, reason = "within the glass")]
    let (first, last) = (strip.start as f32, strip.end as f32);
    for n in 0..60_u8 {
        let turn = turn(n);
        let (from, half) = if n.is_multiple_of(5) { (90.0, 4.0) } else { (108.0, 1.4) };
        // Most ticks are in other strips.
        let (a, b) = (end(turn, from).0, end(turn, 116.0).0);
        if a.max(b) + half + 3.0 < first || a.min(b) - half - 3.0 > last {
            continue;
        }
        let (inner, outer) = (around(end(turn, from), half + 1.0), around(end(turn, 116.0), half + 1.0));
        shape(fb, on((join(inner.0, outer.0), join(inner.1, outer.1))), (ink, ground), beside(turn, half + 1.0), in_bar(turn, (from, 116.0), half));
    }
    if d.minute.is_none() {
        return;
    }
    for (turn, (long, half)) in d.turns() {
        // The ground around each hand keeps one apart from the other, and from the ticks.
        let (hub, tip) = (around((MIDDLE, MIDDLE), half + RIM + 1.0), around(end(turn, long), half + RIM + 1.0));
        let inside = in_bar(turn, (0.0, long), half);
        rimmed(fb, on((join(hub.0, tip.0), join(hub.1, tip.1))), (ink, ground), beside(turn, half + RIM + 1.0), inside);
    }
    let hub = |r: f32| around((MIDDLE, MIDDLE), r + 1.0);
    shape(fb, on(hub(HUB)), (ink, ground), whole, in_disc((MIDDLE, MIDDLE), HUB));
    shape(fb, on(hub(PIN)), (d.hub, ink), whole, in_disc((MIDDLE, MIDDLE), PIN));
}
