//! What names an activity: when it started, and a number drawn for it.

use core::fmt;
use core::num::NonZeroU32;

use wrist_flash::plan::crc32_continue;

/// The number drawn for an activity at its start. It says nothing of order: only an activity's place
/// in the log does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Nonce(NonZeroU32);

impl Nonce {
    /// `n` as a nonce, or `None` for the two never drawn: 0, and all ones, which a page header uses
    /// for none.
    #[must_use]
    pub const fn new(n: u32) -> Option<Self> {
        match NonZeroU32::new(n) {
            Some(n) if n.get() != u32::MAX => Some(Self(n)),
            _ => None,
        }
    }

    /// One made from `seed`, for a start with no random number ready. Seeds of one length that
    /// differ only within 32 bits in a row, as two moments do, give different ones, but for the
    /// one in 2^31 that would be a number never drawn.
    #[must_use]
    pub fn from_seed(seed: &[u8]) -> Self {
        let mut crc = crc32_continue(u32::MAX, seed);
        loop {
            if let Some(nonce) = Self::new(crc) {
                return nonce;
            }
            crc = crc32_continue(crc, &[1]);
        }
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An activity's name, in the log and wherever it is copied: written once, whole, before its first
/// sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorkoutId {
    /// The wall clock at the start, Unix seconds.
    pub start_utc: u32,
    pub nonce: Nonce,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::Nonce;

    #[test]
    fn neither_number_that_means_none_is_a_nonce() {
        assert_eq!((Nonce::new(0), Nonce::new(u32::MAX)), (None, None));
        for n in [1, u32::MAX - 1] {
            assert_eq!(Nonce::new(n).unwrap().get(), n);
        }
    }

    /// The seeds whose hash is 0 and all ones, found by running the CRC backwards.
    #[test]
    fn a_seed_that_hashes_to_a_number_never_drawn_gives_another() {
        use wrist_flash::plan::crc32_continue;
        let table = |i: u32| {
            (0..8).fold(i, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
        };
        for end in [0, u32::MAX] {
            let mut back = end;
            for _ in 0..4 {
                let i = (0..256).find(|&i| table(i) >> 24 == back >> 24).unwrap();
                back = ((back ^ table(i)) << 8) | i;
            }
            let seed = (back ^ u32::MAX).to_le_bytes();
            assert_eq!(crc32_continue(u32::MAX, &seed), end);
            assert_eq!(Nonce::from_seed(&seed).get(), crc32_continue(end, &[1]));
        }
    }

    #[test]
    fn moments_apart_give_different_nonces() {
        let seed = |ticks: u32| {
            let mut seed = [7; 24];
            seed[12..16].copy_from_slice(&ticks.to_le_bytes());
            seed
        };
        let near: BTreeSet<u32> = (0..100_000).map(|t| Nonce::from_seed(&seed(t)).get()).collect();
        assert_eq!(near.len(), 100_000);
    }
}
