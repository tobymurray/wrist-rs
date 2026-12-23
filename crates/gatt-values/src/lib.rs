#![doc = include_str!("../README.md")]
#![no_std]
#![warn(missing_docs)]
#![cfg_attr(
    not(test),
    deny(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used, clippy::expect_used)
)]

pub mod battery;
pub mod current_time;

/// Why a written value was refused, as the ATT error a server answers with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Invalid {
    /// Not the characteristic's length.
    Length,
    /// A field outside its range.
    OutOfRange,
}

impl Invalid {
    /// The ATT error code: Invalid Attribute Value Length (Core Vol 3 Part F 3.4.1.1), or Out of
    /// Range (Core Specification Supplement Part B 1.2).
    #[must_use]
    pub const fn att_error(self) -> u8 {
        match self {
            Self::Length => 0x0D,
            Self::OutOfRange => 0xFF,
        }
    }
}

/// `bytes` as exactly `N` bytes.
fn exact<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Invalid> {
    bytes.try_into().map_err(|_| Invalid::Length)
}
