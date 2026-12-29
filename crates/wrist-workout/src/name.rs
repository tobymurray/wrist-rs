//! What names an activity: when it started, and a number drawn for it.

use core::fmt;
use core::num::NonZeroU32;
use core::str::FromStr;

use wrist_flash::plan::crc32_continue;

use crate::Summary;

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
        write!(f, "{:08x}", self.0)
    }
}

/// Digits a nonce starts with, [`Prefix::SHORTEST`] of them or more: with fewer, a number from
/// elsewhere, such as a record's, could pick an activity by chance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefix {
    value: u32,
    digits: usize,
}

impl Prefix {
    pub const SHORTEST: usize = 4;
    const WHOLE: usize = 8;

    /// Whether `nonce` starts with it.
    #[must_use]
    pub fn starts(self, nonce: Nonce) -> bool {
        let beyond = Self::WHOLE.saturating_sub(self.digits).saturating_mul(4);
        u32::try_from(beyond).ok().and_then(|n| nonce.get().checked_shr(n)) == Some(self.value)
    }

    /// The nonce it is all of.
    #[must_use]
    pub fn whole(self) -> Option<Nonce> {
        Nonce::new(self.value).filter(|_| self.digits == Self::WHOLE)
    }
}

/// Text that is no [`Prefix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAPrefix;

impl fmt::Display for NotAPrefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (shortest, whole) = (Prefix::SHORTEST, Prefix::WHOLE);
        write!(f, "a workout is named by the first {shortest} to {whole} of its hex digits")
    }
}

impl FromStr for Prefix {
    type Err = NotAPrefix;

    fn from_str(s: &str) -> Result<Self, NotAPrefix> {
        // `from_str_radix` takes a sign.
        let digits = (Self::SHORTEST..=Self::WHOLE).contains(&s.len())
            && s.bytes().all(|b| b.is_ascii_hexdigit());
        let value = u32::from_str_radix(s, 16).ok().filter(|_| digits).ok_or(NotAPrefix)?;
        Ok(Self { value, digits: s.len() })
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:0digits$x}", self.value, digits = self.digits)
    }
}

/// What a [`Prefix`] picks of the activities [`Pick::take`] is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    None,
    One(Summary),
    /// More than one starts with it, so none is picked.
    Several,
}

impl Pick {
    /// `s` listed, which `prefix` may pick.
    pub fn take(&mut self, prefix: Prefix, s: &Summary) {
        if prefix.starts(s.header.nonce) {
            *self = if *self == Self::None { Self::One(*s) } else { Self::Several };
        }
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

impl WorkoutId {
    /// Both as one number, never 0; its low half as eight hex digits is the name shown.
    #[must_use]
    pub fn to_u64(self) -> u64 {
        u64::from(self.start_utc) << 32 | u64::from(self.nonce.get())
    }

    /// `None` for a number no activity has.
    #[must_use]
    pub fn from_u64(n: u64) -> Option<Self> {
        let start_utc = u32::try_from(n >> 32).ok()?;
        let nonce = Nonce::new(u32::try_from(n & u64::from(u32::MAX)).ok()?)?;
        Some(Self { start_utc, nonce })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::string::ToString;

    use super::{Nonce, NotAPrefix, Prefix, WorkoutId};

    #[test]
    fn a_name_as_one_number_reads_back() {
        let id = WorkoutId { start_utc: 0x6B2C_1234, nonce: Nonce::new(0x0A1B_2C3D).unwrap() };
        assert_eq!(id.to_u64(), 0x6B2C_1234_0A1B_2C3D);
        assert_eq!(WorkoutId::from_u64(id.to_u64()), Some(id));
        assert_eq!(WorkoutId::from_u64(0x6B2C_1234_0000_0000), None);
    }

    #[test]
    fn neither_number_that_means_none_is_a_nonce() {
        assert_eq!((Nonce::new(0), Nonce::new(u32::MAX)), (None, None));
        for n in [1, u32::MAX - 1] {
            assert_eq!(Nonce::new(n).unwrap().get(), n);
        }
    }

    #[test]
    fn a_nonce_shows_eight_digits_whatever_its_size() {
        for (n, shown) in [(4, "00000004"), (0x3FA9_C01B, "3fa9c01b"), (0x1234_5678, "12345678")] {
            let nonce = Nonce::new(n).unwrap();
            assert_eq!(nonce.to_string(), shown);
            assert_eq!(shown.parse::<Prefix>().unwrap().whole(), Some(nonce));
        }
    }

    #[test]
    fn a_prefix_starts_what_its_digits_start() {
        let nonce = Nonce::new(0x1234_5678).unwrap();
        for (prefix, starts) in [
            ("1234", true),
            ("12345", true),
            ("12345678", true),
            ("5678", false),
            ("1235", false),
            ("12345679", false),
            // Not the number 1234, nor one with zeros before it.
            ("00001234", false),
            ("0123", false),
        ] {
            let p: Prefix = prefix.parse().unwrap();
            assert_eq!((p.starts(nonce), p.to_string().as_str()), (starts, prefix));
        }
        let old = Nonce::new(4).unwrap();
        assert!("0000".parse::<Prefix>().unwrap().starts(old));
        assert_eq!("3FA9".parse::<Prefix>(), "3fa9".parse::<Prefix>());
        assert_eq!("1234567".parse::<Prefix>().unwrap().whole(), None);
    }

    #[test]
    fn what_is_no_prefix_is_refused() {
        for text in ["", "4", "123", "123456789", "+123", "-1234", "0x12", "12 34", "12g4", "abcé"]
        {
            assert_eq!(text.parse::<Prefix>(), Err(NotAPrefix), "{text}");
        }
        assert_eq!(
            NotAPrefix.to_string(),
            "a workout is named by the first 4 to 8 of its hex digits"
        );
        for never in ["00000000", "ffffffff"] {
            assert_eq!(never.parse::<Prefix>().unwrap().whole(), None);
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
