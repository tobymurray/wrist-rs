//! The Battery Service (BAS 1.1).

use core::fmt;

use crate::exact;

/// The Battery Service's UUID.
pub const SERVICE: u16 = 0x180F;

/// Battery Level: the charge left, in percent of full.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Level(u8);

impl Level {
    /// The characteristic's UUID.
    pub const UUID: u16 = 0x2A19;
    /// 0%.
    pub const EMPTY: Self = Self(0);
    /// 100%.
    pub const FULL: Self = Self(100);

    /// `percent` of full, if at most 100.
    #[must_use]
    pub const fn new(percent: u8) -> Option<Self> {
        if percent <= 100 {
            Some(Self(percent))
        } else {
            None
        }
    }

    /// From 0 to 100.
    #[must_use]
    pub const fn percent(self) -> u8 {
        self.0
    }
}

impl From<Level> for [u8; 1] {
    fn from(level: Level) -> Self {
        [level.0]
    }
}

impl TryFrom<&[u8]> for Level {
    type Error = Invalid;

    fn try_from(bytes: &[u8]) -> Result<Self, Invalid> {
        let [percent] = exact(bytes, Invalid::Length)?;
        Self::new(percent).ok_or(Invalid::OutOfRange)
    }
}

/// Why bytes read are not a Battery Level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Invalid {
    /// Not one byte.
    Length,
    /// Above 100%.
    OutOfRange,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "a Battery Level is one byte",
            Self::OutOfRange => "a Battery Level is at most 100%",
        })
    }
}

impl core::error::Error for Invalid {}
