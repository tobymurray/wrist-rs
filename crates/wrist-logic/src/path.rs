//! The way back: what was opened from what, bounded.

/// The most steps back remembered; past it the oldest goes.
pub const MOST_DEEP: usize = 8;

/// What is under the screen up, the latest last, with no gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Path<T>([Option<T>; MOST_DEEP]);

impl<T: Copy> Default for Path<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Copy> Path<T> {
    #[must_use]
    pub const fn new() -> Self {
        Self([None; MOST_DEEP])
    }

    pub fn push(&mut self, step: T) {
        if self.0[MOST_DEEP - 1].is_some() {
            self.0.rotate_left(1);
            self.0[MOST_DEEP - 1] = None;
        }
        if let Some(free) = self.0.iter_mut().find(|o| o.is_none()) {
            *free = Some(step);
        }
    }

    pub fn pop(&mut self) -> Option<T> {
        self.0.iter_mut().rev().find(|o| o.is_some()).and_then(Option::take)
    }

    #[must_use]
    pub fn top(&self) -> Option<T> {
        self.latest_first().next()
    }

    pub fn latest_first(&self) -> impl Iterator<Item = T> + '_ {
        self.0.iter().rev().flatten().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_the_deepest_the_oldest_step_goes() {
        let mut path = Path::new();
        for step in 0..=MOST_DEEP {
            path.push(step);
            assert_eq!(path.top(), Some(step));
        }
        assert!(path.latest_first().eq((1..=MOST_DEEP).rev()));
        assert_eq!(path.pop(), Some(MOST_DEEP));
        path.push(20);
        assert!(path.latest_first().eq([20].into_iter().chain((1..MOST_DEEP).rev())));
        while path.pop().is_some() {}
        assert_eq!(path, Path::new());
    }
}
