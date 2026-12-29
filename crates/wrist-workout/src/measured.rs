//! What a recording under way has measured: how far, how fast, and the shape of its route.

use crate::route::{Route, Sketch};
use crate::rowing::Distance;
use crate::sample::Sample;
use crate::track::Track;

/// From the rowing machine where there is one, else from the positions recorded.
#[derive(Clone, Debug)]
pub struct Measured {
    track: Track,
    route: Route,
    rower: Option<Distance>,
    rowed_m: u32,
}

impl Measured {
    /// At the start, with the rowing machine's `reading` of it if one is recorded from:
    /// decimetres into a piece, and its hundredths of a second.
    #[must_use]
    pub fn new(reading: Option<(u32, u32)>) -> Self {
        let rower = reading.map(|(dm, cs)| Distance::new(dm, cs));
        Self { track: Track::default(), route: Route::default(), rower, rowed_m: 0 }
    }

    /// The centimetres rowed since the start, for the next sample, by a machine's reading as
    /// [`Measured::new`] has it; `None` when not recorded from one.
    pub fn rowed(&mut self, dm: u32, cs: u32) -> Option<u32> {
        self.rower.as_mut().map(|rower| rower.update(dm, cs))
    }

    /// `sample` was recorded for `second`.
    pub fn recorded(&mut self, second: u32, sample: &Sample) {
        self.track.record(second, sample.position);
        if let Some(here) = sample.position {
            self.route.record(here);
        }
        if let Some(cm) = sample.rower.distance_cm {
            self.rowed_m = cm / 100;
        }
    }

    /// Resumed after a pause, with the machine's reading then, if it gave one: how far the wearer
    /// went meanwhile is not counted.
    pub fn resumed(&mut self, reading: Option<(u32, u32)>) {
        self.track.resumed();
        if let Some(rower) = &mut self.rower {
            rower.resumed(reading);
        }
    }

    /// Whole metres so far; `None` for a recording that never had a position.
    #[must_use]
    pub fn metres(&self) -> Option<u32> {
        if self.rower.is_some() {
            Some(self.rowed_m)
        } else {
            self.track.metres()
        }
    }

    /// Seconds a kilometre at `second`: the machine's, by the `speed_mm_s` it gives now, or
    /// [`Track::pace_s_km`].
    #[must_use]
    pub fn pace_s_km(&self, second: u32, speed_mm_s: Option<u16>) -> Option<u32> {
        if self.rower.is_some() {
            1_000_000_u32.checked_div(speed_mm_s?.into())
        } else {
            self.track.pace_s_km(second)
        }
    }

    #[must_use]
    pub fn sketch(&self) -> Sketch {
        self.route.sketch()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Rower;

    /// 3 m a second, due north.
    fn ran(second: u32) -> Sample {
        let lat = 450_000_000 + i32::try_from(second * 270).unwrap();
        Sample { position: Some((lat, -750_000_000)), ..Sample::default() }
    }

    fn rowed(m: &mut Measured, dm: u32, cs: u32) -> Sample {
        Sample {
            rower: Rower { distance_cm: m.rowed(dm, cs), ..Rower::default() },
            ..Sample::default()
        }
    }

    #[test]
    fn a_run_measures_nothing_until_it_has_a_position() {
        let mut m = Measured::new(None);
        for second in 0..60 {
            m.recorded(second, &Sample::default());
        }
        assert_eq!((m.metres(), m.rowed(500, 100)), (None, None));
        m.recorded(60, &ran(60));
        assert_eq!(m.metres(), Some(0));
        (61..=70).for_each(|s| m.recorded(s, &ran(s)));
        assert!((29..=30).contains(&m.metres().unwrap()), "{:?}", m.metres());
        assert_eq!(m.pace_s_km(70, Some(4_000)), Some(335), "its own, whatever a machine gives");
        assert!(m.sketch().points().len() > 1);
    }

    #[test]
    fn a_pause_adds_nothing_to_a_run() {
        let mut m = Measured::new(None);
        (0..=10).for_each(|s| m.recorded(s, &ran(s)));
        let before = m.metres();
        m.resumed(None);
        assert_eq!(m.metres(), before);
        m.recorded(100, &ran(100));
        assert_eq!((m.metres(), m.pace_s_km(100, None)), (before, None));
    }

    #[test]
    fn a_row_counts_from_its_start_and_not_through_a_pause() {
        let mut m = Measured::new(Some((1_000, 0)));
        assert_eq!(m.metres(), Some(0));
        let sample = rowed(&mut m, 1_500, 1_000);
        assert_eq!(
            (sample.rower.distance_cm, m.metres()),
            (Some(5_000), Some(0)),
            "not recorded yet"
        );
        m.recorded(1, &sample);
        assert_eq!(m.metres(), Some(50));
        m.resumed(Some((2_500, 3_000)));
        let sample = rowed(&mut m, 2_600, 3_100);
        m.recorded(2, &sample);
        assert_eq!(m.metres(), Some(60));
    }

    #[test]
    fn a_row_has_the_machines_pace_while_it_gives_one() {
        let m = Measured::new(Some((0, 0)));
        assert_eq!(
            [Some(4_000), Some(0), None].map(|v| m.pace_s_km(9, v)),
            [Some(250), None, None]
        );
    }

    /// The machine's distance is since the start, so the next sample recorded makes up for one that
    /// was not.
    #[test]
    fn a_sample_the_log_refused_loses_no_distance() {
        let mut m = Measured::new(Some((0, 0)));
        let _refused = rowed(&mut m, 100, 100);
        let sample = rowed(&mut m, 200, 200);
        m.recorded(2, &sample);
        assert_eq!(m.metres(), Some(20));
    }
}
