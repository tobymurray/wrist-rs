//! A row's distance as the activity records it.

/// Distance since the recording began, counting on from wherever the PM5's counter restarts.
#[derive(Clone, Copy, Debug)]
pub struct Distance {
    previous_dm: u32,
    total_dm: u32,
}

impl Distance {
    #[must_use]
    pub const fn new(baseline_dm: u32) -> Self {
        Self { previous_dm: baseline_dm, total_dm: 0 }
    }

    pub fn update(&mut self, dm: u32) -> u32 {
        let advanced = dm.checked_sub(self.previous_dm).unwrap_or(dm);
        self.total_dm = self.total_dm.saturating_add(advanced);
        self.previous_dm = dm;
        self.total_dm.saturating_mul(10).min(u32::MAX.saturating_sub(1))
    }
}
