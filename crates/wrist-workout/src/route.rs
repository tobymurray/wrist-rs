//! The shape of a recording's route: its positions thinned as it grows to what one screen can show.

/// Positions kept, the latest with them.
pub const KEPT: usize = 128;
/// Metres between those kept to begin with; twice as many each time there is no more room.
const APART_M: f32 = 10.0;
/// The least the picture spans, so standing still does not fill it.
const SPANS_M: f32 = 100.0;
/// Metres in 1e-7 of a degree of latitude.
const METRES_E7: f32 = 0.011_132;

/// The picture's columns and rows.
pub const WIDE: u8 = 148;
pub const HIGH: u8 = 132;

/// A route thinned: positions about evenly spaced, and the latest. Ground gone over again is not
/// kept again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    points: [(i32, i32); KEPT],
    /// How many are set, the last of them the latest position.
    n: usize,
    /// A bit for each that has no line from the one before.
    begins: u128,
    /// The one before the latest was on a line already kept.
    known: bool,
    apart_m: f32,
}

impl Default for Route {
    fn default() -> Self {
        Self { points: [(0, 0); KEPT], n: 0, begins: 0, known: false, apart_m: APART_M }
    }
}

/// A route's picture, north up: points in [`WIDE`] by [`HIGH`], from the start to the latest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sketch {
    points: [(u8, u8); KEPT],
    n: u8,
    begins: u128,
}

impl Sketch {
    pub const EMPTY: Self = Self { points: [(0, 0); KEPT], n: 0, begins: 0 };

    #[must_use]
    pub fn points(&self) -> &[(u8, u8)] {
        self.points.get(..usize::from(self.n)).unwrap_or(&[])
    }

    /// The lines between them.
    pub fn lines(&self) -> impl Iterator<Item = ((u8, u8), (u8, u8))> + '_ {
        lines(self.points(), self.begins)
    }
}

/// The lines from each of `points` to the next, but for one that begins.
fn lines<P: Copy>(points: &[P], begins: u128) -> impl Iterator<Item = (P, P)> + '_ {
    let pairs = points.iter().zip(points.iter().skip(1)).enumerate();
    pairs.filter(move |(at, _)| begins >> at & 2 == 0).map(|(_, (&from, &to))| (from, to))
}

/// How much shorter a degree of longitude is than one of latitude at `lat`.
#[allow(clippy::cast_precision_loss, reason = "a latitude")]
fn narrow((lat, _): (i32, i32)) -> f32 {
    libm::cosf((lat as f32 * 1e-7).to_radians())
}

/// Metres east and south from `a` to `b`, at a latitude as [`narrow`] as this.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, reason = "metres")]
fn metres(a: (i32, i32), b: (i32, i32), narrow: f32) -> (f32, f32) {
    let east = if let Some(east @ -1_800_000_000..=1_800_000_000) = b.1.checked_sub(a.1) {
        east as f32
    } else {
        // The short way over the antimeridian.
        let east = f64::from(b.1) - f64::from(a.1);
        (east - east.signum() * 3.6e9) as f32
    };
    (east * METRES_E7 * narrow, a.0.saturating_sub(b.0) as f32 * METRES_E7)
}

fn squared((x, y): (f32, f32)) -> f32 {
    x * x + y * y
}

/// Metres, squared, from `here` to the line from `a` to `b`.
fn off_squared(here: (i32, i32), a: (i32, i32), b: (i32, i32), narrow: f32) -> f32 {
    let (line, to) = (metres(a, b, narrow), metres(a, here, narrow));
    let (long, along) = (squared(line), line.0 * to.0 + line.1 * to.1);
    if along <= 0.0 {
        return squared(to);
    }
    let along = (along / long).min(1.0);
    squared((to.0 - line.0 * along, to.1 - line.1 * along))
}

impl Route {
    /// A position recorded.
    pub fn record(&mut self, here: (i32, i32)) {
        let narrow = narrow(here);
        self.add(here, false, narrow);
        while self.n == KEPT {
            self.thin(narrow);
        }
    }

    /// `here` is the latest; `begins`, with no line to it.
    fn add(&mut self, here: (i32, i32), begins: bool, narrow: f32) {
        let mut newest = self.set().iter().rev();
        if let (Some(&to), Some(&from)) = (newest.next(), newest.next()) {
            // The latest moves on until it is far enough from the one before it to be kept too.
            if !begins
                && !self.begun(1)
                && squared(metres(from, to, narrow)) < self.apart_m * self.apart_m
            {
                return self.move_to(here);
            }
            let kept = self.points.get(..self.n.saturating_sub(1)).unwrap_or(&[]);
            let near = self.apart_m * self.apart_m / 4.0;
            let on_line = |here| {
                lines(kept, self.begins).any(|(a, b)| off_squared(here, a, b, narrow) < near)
            };
            let known = on_line(to);
            let middle = (i32::midpoint(from.0, to.0), i32::midpoint(from.1, to.1));
            if known && self.known && on_line(middle) {
                if self.begun(2) {
                    self.n = self.n.saturating_sub(1);
                    self.move_to(to);
                } else {
                    self.begins |= 1 << self.n >> 1;
                }
            }
            self.known = known;
        }
        if begins {
            if self.begun(1) {
                return self.move_to(here);
            }
            self.begins |= 1 << self.n;
        }
        self.n = self.n.saturating_add(1);
        self.move_to(here);
    }

    /// Whether the point `back` from the end, the latest being 1, begins.
    fn begun(&self, back: usize) -> bool {
        self.n.checked_sub(back).is_some_and(|at| self.begins >> at & 1 != 0)
    }

    fn move_to(&mut self, here: (i32, i32)) {
        if let Some(latest) = self.n.checked_sub(1).and_then(|at| self.points.get_mut(at)) {
            *latest = here;
        }
    }

    fn set(&self) -> &[(i32, i32)] {
        self.points.get(..self.n).unwrap_or(&[])
    }

    /// Recorded over again, twice as far apart.
    fn thin(&mut self, narrow: f32) {
        let all = *self;
        *self = Self::default();
        self.apart_m = all.apart_m * 2.0;
        for (at, &here) in all.set().iter().enumerate() {
            self.add(here, all.begins >> at & 1 != 0, narrow);
        }
    }

    /// The whole of it as large as the picture takes, in its middle.
    #[must_use]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "metres, and places in the picture"
    )]
    pub fn sketch(&self) -> Sketch {
        let mut sketch = Sketch::EMPTY;
        let points = self.set();
        let Some(&first) = points.first() else { return sketch };
        let narrow = narrow(first);
        let metres = |&here: &(i32, i32)| metres(first, here, narrow);
        let (mut left, mut right, mut top, mut bottom) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
        for (x, y) in points.iter().map(metres) {
            (left, right, top, bottom) = (left.min(x), right.max(x), top.min(y), bottom.max(y));
        }
        let (wide, high) = (f32::from(WIDE) - 1.0, f32::from(HIGH) - 1.0);
        let scale = (wide / (right - left).max(SPANS_M)).min(high / (bottom - top).max(SPANS_M));
        for (to, (x, y)) in sketch.points.iter_mut().zip(points.iter().map(metres)) {
            let at = |v: f32, (from, to): (f32, f32), room: f32| {
                ((v - f32::midpoint(from, to)) * scale + room / 2.0 + 0.5) as u8
            };
            *to = (at(x, (left, right), wide), at(y, (top, bottom), high));
        }
        sketch.n = u8::try_from(points.len()).unwrap_or(0);
        sketch.begins = self.begins;
        sketch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::metres_between;

    const HOME: (i32, i32) = (450_000_000, -750_000_000);

    /// `east` and `north` metres of home.
    #[allow(clippy::cast_possible_truncation, reason = "a few kilometres")]
    fn at(east: f64, north: f64) -> (i32, i32) {
        (
            HOME.0 + (north / 0.011_132) as i32,
            HOME.1 + (east / 0.011_132 / libm::cos(45_f64.to_radians())) as i32,
        )
    }

    fn after(steps: impl Iterator<Item = (i32, i32)>) -> Route {
        let mut r = Route::default();
        steps.for_each(|p| r.record(p));
        r
    }

    #[test]
    fn a_marathon_keeps_its_start_its_end_and_an_even_spacing() {
        let r = after((0..14_065).map(|s| at(f64::from(s) * 3.0, 0.0)));
        let points = &r.points[..r.n];
        assert!((KEPT / 2..=KEPT).contains(&r.n), "{}", r.n);
        assert_eq!((points[0], points[r.n - 1]), (at(0.0, 0.0), at(42_192.0, 0.0)));
        for pair in points[..r.n - 1].windows(2) {
            let (apart, least) = (metres_between(pair[0], pair[1]), f64::from(r.apart_m));
            assert!((least * 0.9..least * 1.6).contains(&apart), "{apart} of {least}");
        }
    }

    #[test]
    fn the_latest_position_is_always_the_last_point() {
        let mut r = Route::default();
        assert_eq!(r.sketch(), Sketch::EMPTY);
        for s in 0..5_000 {
            let here = at(f64::from(s) * 3.0, f64::from(s % 700));
            r.record(here);
            assert_eq!((r.points[0], r.points[r.n - 1]), (at(0.0, 0.0), here), "{s}");
        }
    }

    #[test]
    fn north_is_up_and_the_shape_keeps_its_proportions() {
        // East 800 m, then north 400.
        let r = after(
            (0..=800)
                .step_by(5)
                .map(|m| at(f64::from(m), 0.0))
                .chain((0..=400).step_by(5).map(|m| at(800.0, f64::from(m)))),
        );
        let sketch = r.sketch();
        let (start, end) = (sketch.points()[0], *sketch.points().last().unwrap());
        assert_eq!((start.0, end.0), (0, WIDE - 1));
        assert!((73..=75).contains(&(start.1 - end.1)), "{start:?} {end:?}");
        assert!(start.1 + end.1 >= HIGH - 2 && start.1 + end.1 <= HIGH, "in the middle");
    }

    #[test]
    fn standing_still_stays_small_and_nothing_leaves_the_picture() {
        let still = after((0..600).map(|s| at(f64::from(s % 5), f64::from(s % 3)))).sketch();
        assert!(still
            .points()
            .iter()
            .all(|&(x, y)| x.abs_diff(WIDE / 2) < 9 && y.abs_diff(HIGH / 2) < 9));
        for far in [
            at(100_000.0, 3.0),
            at(3.0, 100_000.0),
            at(-20_000.0, -50_000.0),
            (HOME.0, 1_799_999_999),
        ] {
            let sketch = after([HOME, far, HOME].into_iter()).sketch();
            assert!(sketch.points().iter().all(|&(x, y)| x < WIDE && y < HIGH), "{far:?}");
        }
    }

    #[test]
    fn a_route_over_the_antimeridian_is_as_small_as_it_is() {
        let sketch = after([(0, 1_799_990_000), (0, -1_799_990_000)].into_iter()).sketch();
        assert_eq!((sketch.points()[0].0, sketch.points()[1].0), (0, WIDE - 1), "222 m east");
        let (west, east) = ((0, 1_799_990_000), (0, -1_799_990_000));
        assert!((metres(west, east, 1.0).0 - 222.64).abs() < 0.1);
        assert!((metres(east, west, 1.0).0 + 222.64).abs() < 0.1);
    }

    /// Metres round a 400 m track to a place on it.
    fn track(m: f64) -> (f64, f64) {
        let (straight, r) = (84.4, 36.8);
        let m = m % 400.0;
        let bend = |m: f64| (r * libm::sin(m / r), r - r * libm::cos(m / r));
        if m < straight {
            (m, 0.0)
        } else if m < 200.0 {
            (straight + bend(m - straight).0, bend(m - straight).1)
        } else {
            let (x, y) = track(m - 200.0);
            (straight - x, 2.0 * r - y)
        }
    }

    /// Metres from `here` to the nearest line of `r`.
    fn off(r: &Route, here: (i32, i32)) -> f32 {
        lines(r.set(), r.begins)
            .map(|(a, b)| off_squared(here, a, b, narrow(HOME)).sqrt())
            .fold(f32::MAX, f32::min)
    }

    #[test]
    fn a_short_way_gone_over_again_and_again_keeps_its_shape() {
        for (wander, most) in [(0.0, 3.0), (4.0, 9.0)] {
            let place = |s: i32| {
                let (x, y) = track(f64::from(s) * 3.0);
                at(
                    x + wander * libm::sin(f64::from(s) / 37.0),
                    y + wander * libm::cos(f64::from(s) / 53.0),
                )
            };
            let mut r = Route::default();
            for s in 0..7_000 {
                r.record(place(s));
            }
            for s in 0..7_000 {
                assert!(off(&r, place(s)) < most, "{s} is {} off", off(&r, place(s)));
            }
            for (a, b) in lines(r.set(), r.begins) {
                let middle = (i32::midpoint(a.0, b.0), i32::midpoint(a.1, b.1));
                let nearest = (0..400)
                    .map(|m| track(f64::from(m)))
                    .map(|(x, y)| metres_between(middle, at(x, y)))
                    .fold(f64::MAX, f64::min);
                assert!(nearest < 9.0, "a line {nearest} off the track");
            }
            assert_eq!(r.apart_m, APART_M);
        }
    }

    #[test]
    fn the_other_side_of_the_road_is_the_same_ground() {
        for (aside, again) in [(4.0, false), (6.0, true)] {
            let there = (0..=100).map(|m| at(f64::from(m) * 3.0, 0.0));
            let back = (0..=100).rev().map(|m| at(f64::from(m) * 3.0, aside));
            let (one, both) = (after(there.clone()).n, after(there.chain(back)).n);
            assert_eq!(both > one + 5, again, "{aside}: {one}, then {both}");
        }
    }

    #[test]
    fn new_ground_after_old_is_drawn_from_where_it_leaves() {
        // East and north, back round the corner, then south: a little, and until it is thinned.
        for south in [60, 3_000] {
            let out = (0..=400).map(|m| (m, 0)).chain((1..=400).map(|m| (400, m)));
            let back = (0..400).rev().map(|m| (400, m)).chain((200..400).rev().map(|m| (m, 0)));
            let way = out.chain(back).chain((1..=south).map(|m| (200, -m)));
            let r = after(way.map(|(e, n)| at(f64::from(e), f64::from(n))));
            let off = |e, n| off(&r, at(e, n));
            assert!([(100.0, 0.0), (300.0, 0.0), (400.0, 200.0), (200.0, -40.0)]
                .iter()
                .all(|&(e, n)| off(e, n) < r.apart_m));
            assert!(off(300.0, 200.0) > 80.0 && off(340.0, 120.0) > 50.0, "nothing across");
        }
    }

    #[test]
    fn a_way_across_without_fixes_is_a_line() {
        // Round a square, then from the middle of one side to that of the other.
        let side = |of: fn(f64) -> (f64, f64)| (0..100).map(move |m| of(f64::from(m) * 4.0));
        let round = side(|m| (m, 0.0))
            .chain(side(|m| (400.0, m)))
            .chain(side(|m| (400.0 - m, 400.0)))
            .chain(side(|m| (0.0, 400.0 - m)))
            .chain(side(|m| (m / 2.0, 0.0)));
        let on = side(|m| (200.0 + m / 2.0, 400.0));
        let r = after(round.chain(on).map(|(x, y)| at(x, y)));
        assert!(off(&r, at(200.0, 200.0)) < 10.0, "{}", off(&r, at(200.0, 200.0)));
    }

    #[test]
    fn rows_up_and_down_a_field_always_leave_room_and_a_line_to_the_latest() {
        let mut r = Route::default();
        for s in 0..20_000 {
            let (row, along) = (f64::from(s * 3 / 600), f64::from(s * 3 % 600));
            r.record(at(if row % 2.0 == 0.0 { along } else { 600.0 - along }, row * 20.0));
            assert!(r.n < KEPT && r.begins >> r.n == 0, "{s}");
            assert!(!r.begun(1), "{s}");
            assert_eq!(r.sketch().lines().count(), r.n - 1 - r.begins.count_ones() as usize);
        }
    }

    #[test]
    fn a_row_of_pieces_too_short_to_keep_is_thinned_away() {
        let mut r = Route {
            n: KEPT,
            begins: 0x5555_5555_5555_5555_5555_5555_5555_5554,
            ..Route::default()
        };
        for (n, p) in (0_i32..).zip(r.points.iter_mut()) {
            *p = at(f64::from(n) * 0.1, 0.0);
        }
        r.record(at(13.0, 0.0));
        assert!(r.n < KEPT / 2, "{}", r.n);
    }
}
