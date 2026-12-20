//! A row's distance as the activity records it.

/// Distance since the recording began, counting on from wherever the PM5's piece restarts: a
/// reading whose time or distance went back is a new piece, all of it rowed since.
#[derive(Clone, Copy, Debug)]
pub struct Distance {
    previous_dm: u32,
    previous_cs: u32,
    total_dm: u32,
}

impl Distance {
    /// From the PM5's reading at the start: `dm` into a piece `cs` hundredths of a second old.
    #[must_use]
    pub const fn new(dm: u32, cs: u32) -> Self {
        Self { previous_dm: dm, previous_cs: cs, total_dm: 0 }
    }

    /// The distance since the start, in centimetres, after the PM5's reading of `dm` into a piece
    /// `cs` old.
    pub fn update(&mut self, dm: u32, cs: u32) -> u32 {
        let advanced = match dm.checked_sub(self.previous_dm) {
            Some(more) if cs >= self.previous_cs => more,
            _ => dm,
        };
        self.total_dm = self.total_dm.saturating_add(advanced);
        (self.previous_dm, self.previous_cs) = (dm, cs);
        self.total_dm.saturating_mul(10).min(u32::MAX.saturating_sub(1))
    }
}
