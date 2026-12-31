//! The distance and pace of a recording under way, from the positions it records.

/// The Earth's mean radius (IUGG).
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// The great-circle distance between two positions in 1e-7 degrees.
#[must_use]
pub fn metres_between(from: (i32, i32), to: (i32, i32)) -> f64 {
    let radians = |e7: i32| (f64::from(e7) * 1e-7).to_radians();
    let (lat0, lat1) = (radians(from.0), radians(to.0));
    let half_lat = (lat1 - lat0) / 2.0;
    let half_lon = (radians(to.1) - radians(from.1)) / 2.0;
    let (sin_lat, sin_lon) = (libm::sin(half_lat), libm::sin(half_lon));
    let h = sin_lat * sin_lat + libm::cos(lat0) * libm::cos(lat1) * sin_lon * sin_lon;
    2.0 * EARTH_RADIUS_M * libm::asin(libm::sqrt(h.min(1.0)))
}

/// The metres of a lap a sport marks by itself.
pub const AUTO_LAP_M: u32 = 1_000;

/// Seconds the pace is over.
const PACE_OVER_S: u32 = 10;
/// The least of them it is given from.
const PACE_FROM_S: u32 = 5;
/// Seconds without a position after which there is no pace.
const PACE_HOLDS_S: u32 = 3;
/// A slower pace than this is standing about.
const SLOWEST_S_KM: u32 = 1_800;
/// The shortest distance an average pace is given over.
const AVERAGE_FROM_M: u32 = 100;
/// What the pace is rounded to: GPS knows it no better.
const PACE_STEP_S: u32 = 5;

const KEPT: usize = PACE_OVER_S as usize + 1;

/// What a recording's positions add up to.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Track {
    last: Option<(i32, i32)>,
    /// `None` until there is a position.
    metres: Option<f64>,
    /// The latest seconds with a position and the distance at each, oldest first, the first
    /// `kept` of them set.
    recent: [(u32, f64); KEPT],
    kept: usize,
}

impl Track {
    /// The position recorded for `second`, if there was one.
    pub fn record(&mut self, second: u32, position: Option<(i32, i32)>) {
        let Some(here) = position else { return };
        let metres =
            self.metres.unwrap_or(0.0) + self.last.map_or(0.0, |from| metres_between(from, here));
        self.metres = Some(metres);
        self.last = Some(here);
        if self.kept == KEPT {
            self.recent.rotate_left(1);
        } else {
            self.kept = self.kept.saturating_add(1);
        }
        if let Some(newest) = self.kept.checked_sub(1).and_then(|at| self.recent.get_mut(at)) {
            *newest = (second, metres);
        }
    }

    /// Resumed after a pause: how far the wearer went meanwhile is not counted.
    pub fn resumed(&mut self) {
        (self.last, self.kept) = (None, 0);
    }

    /// Whole metres so far; `None` until there is a position.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive, and it saturates"
    )]
    pub fn metres(&self) -> Option<u32> {
        self.metres.map(|m| m as u32)
    }

    /// Seconds a kilometre over the last [`PACE_OVER_S`] at `second`, to the nearest
    /// [`PACE_STEP_S`]; `None` with too few positions, none lately, or standing about.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive, and it saturates"
    )]
    pub fn pace_s_km(&self, second: u32) -> Option<u32> {
        let recent = self.recent.get(..self.kept)?;
        let &(end, to) = recent.last()?;
        let &(start, from) =
            recent.iter().find(|&&(at, _)| at.saturating_add(PACE_OVER_S) >= second)?;
        let over = end.checked_sub(start).filter(|&s| s >= PACE_FROM_S)?;
        if second.saturating_sub(end) > PACE_HOLDS_S || to <= from {
            return None;
        }
        rounded((f64::from(over) * 1_000.0 / (to - from)) as u32)
    }
}

fn rounded(s_km: u32) -> Option<u32> {
    let steps = s_km.saturating_add(PACE_STEP_S / 2).checked_div(PACE_STEP_S)?;
    (s_km <= SLOWEST_S_KM).then(|| steps.saturating_mul(PACE_STEP_S))
}

/// Seconds a kilometre over `metres` in `seconds`, exact; `None` until there is enough to say.
#[must_use]
pub fn average_s_km(seconds: u32, metres: u32) -> Option<u32> {
    if metres < AVERAGE_FROM_M {
        return None;
    }
    let s_km = u64::from(seconds).saturating_mul(1_000).checked_div(u64::from(metres))?;
    u32::try_from(s_km).ok().filter(|&s| s < 100 * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A position `m` metres north of the start.
    #[allow(clippy::unnecessary_wraps, reason = "as a track takes it")]
    fn north(m: f64) -> Option<(i32, i32)> {
        #[allow(clippy::cast_possible_truncation, reason = "a few kilometres")]
        Some((450_000_000 + (m / (EARTH_RADIUS_M * 1e-7_f64.to_radians())) as i32, -750_000_000))
    }

    #[test]
    fn a_slow_walk_has_a_pace() {
        let mut t = Track::default();
        for s in 0..=60 {
            t.record(s, north(f64::from(s) * 0.75));
        }
        assert!(
            t.pace_s_km(60).is_some_and(|p| (1_325..=1_345).contains(&p)),
            "{:?}",
            t.pace_s_km(60)
        );
    }

    #[test]
    fn a_kilometre_at_five_and_a_half_minutes_reads_so() {
        let mut t = Track::default();
        for s in 0..=330 {
            t.record(s, north(f64::from(s) * 1_000.0 / 330.0));
            let pace = t.pace_s_km(s);
            assert_eq!(pace.is_some(), s >= PACE_FROM_S, "{s}: {pace:?}");
            assert!(pace.is_none_or(|p| (325..=335).contains(&p)), "{s}: {pace:?}");
        }
        assert!(t.metres().is_some_and(|m| (999..=1_000).contains(&m)), "{:?}", t.metres());
        assert_eq!(average_s_km(330, 1_000), Some(330));
    }

    #[test]
    fn pace_follows_a_change_within_its_ten_seconds() {
        let mut t = Track::default();
        let mut at = 0.0;
        for s in 0..60 {
            t.record(s, north(at));
            at += if s < 30 { 2.5 } else { 4.0 };
        }
        assert_eq!(t.pace_s_km(59), Some(250));
        // Five of the ten at each speed.
        let mut t = Track::default();
        for s in 0..=15 {
            t.record(s, north(f64::from(s) * 2.0 + f64::from(s.saturating_sub(10)) * 2.0));
        }
        assert_eq!(t.pace_s_km(15), Some(335));
    }

    #[test]
    fn a_missed_position_is_bridged_and_a_lost_fix_has_no_pace() {
        let mut t = Track::default();
        for s in 0..20 {
            t.record(s, if s == 12 { None } else { north(f64::from(s) * 3.0) });
        }
        assert_eq!(
            t.metres(),
            Some(56),
            "19 seconds of 3 m, short of whole by the rounding of positions"
        );
        assert!(t.pace_s_km(19 + PACE_HOLDS_S).is_some());
        assert_eq!(t.pace_s_km(19 + PACE_HOLDS_S + 1), None);
    }

    #[test]
    fn standing_still_has_no_pace() {
        let mut t = Track::default();
        for s in 0..30 {
            t.record(s, north(f64::from(s % 2) * 0.3));
        }
        assert_eq!(t.pace_s_km(29), None);
    }

    #[test]
    fn what_was_walked_in_a_pause_is_not_counted() {
        let mut t = Track::default();
        for s in 0..10 {
            t.record(s, north(f64::from(s) * 3.0));
        }
        let before = t.metres();
        t.resumed();
        t.record(100, north(500.0));
        assert_eq!((t.metres(), t.pace_s_km(100)), (before, None));
    }

    #[test]
    fn an_average_waits_for_some_distance() {
        assert_eq!(average_s_km(30, 99), None);
        assert_eq!(average_s_km(30, 100), Some(300));
        assert_eq!((average_s_km(5_999, 1_000), average_s_km(6_000, 1_000)), (Some(5_999), None));
        assert_eq!(average_s_km(1_431, 4_270), Some(335));
        assert_eq!(average_s_km(u32::MAX, 100), None);
    }
}
