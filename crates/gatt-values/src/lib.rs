#![doc = include_str!("../README.md")]
#![no_std]
#![warn(missing_docs)]
#![cfg_attr(
    not(test),
    deny(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used, clippy::expect_used)
)]

pub mod battery;
pub mod current_time;

fn exact<const N: usize, E>(bytes: &[u8], wrong_length: E) -> Result<[u8; N], E> {
    bytes.try_into().map_err(|_| wrong_length)
}
