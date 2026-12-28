//! The names of the files a workout and a capture are copied to.

use core::fmt;

use wrist_workout::record::{local_start, Kind};
use wrist_workout::Nonce;

use crate::time::{civil_of_seconds, Civil};

/// A start by the clock where it was, as a file's name begins: `2026-12-10-1720`.
#[derive(Clone, Copy, Debug)]
pub struct Stamp(Civil);

impl Stamp {
    #[must_use]
    pub fn new(start_utc: u32, zone_quarters: Option<i8>) -> Self {
        Self(civil_of_seconds(local_start(start_utc, zone_quarters)))
    }
}

impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = self.0;
        write!(f, "{:04}-{:02}-{:02}-{:02}{:02}", c.year, c.month, c.day, c.hour, c.minute)
    }
}

/// A workout's FIT file: `2026-12-10-1720-cardio-3fa9c01b.fit`.
#[derive(Clone, Copy, Debug)]
pub struct FitName {
    stamp: Stamp,
    word: &'static str,
    nonce: Nonce,
}

impl FitName {
    /// Bytes the longest takes.
    pub const LONGEST: usize = 39;

    #[must_use]
    pub fn new(stamp: Stamp, sport: u8, sub_sport: u8, nonce: Nonce) -> Self {
        Self { stamp, word: Kind::name_of(sport, sub_sport), nonce }
    }
}

impl fmt::Display for FitName {
    /// A longer word is cut, to leave the drive's names room for the nonce and the extension.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{:.10}-{}.fit", self.stamp, self.word, self.nonce)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_sport_leaves_a_file_its_nonce_and_extension() {
        let stamp = Stamp::new(1_798_039_865, None);
        for (word, named) in [
            ("row", "2026-12-23-1531-row-3fa9c01b.fit"),
            ("cross-country-skiing", "2026-12-23-1531-cross-coun-3fa9c01b.fit"),
        ] {
            let name = FitName { stamp, word, nonce: Nonce::new(0x3FA9_C01B).unwrap() }.to_string();
            assert_eq!(name, named);
            assert!(name.len() <= FitName::LONGEST);
        }
    }

    #[test]
    fn a_file_is_dated_where_it_started() {
        let name = |zone| FitName::new(Stamp::new(1_798_761_598, zone), 64, 94, Nonce::new(4).unwrap());
        assert_eq!(name(None).to_string(), "2026-12-31-2359-squash-00000004.fit");
        assert_eq!(name(Some(4)).to_string(), "2027-01-01-0059-squash-00000004.fit");
    }
}
