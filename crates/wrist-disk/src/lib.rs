//! The watch's eMMC (JEDEC JESD84-B51).
#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::arithmetic_side_effects
    )
)]

mod sector;

pub use sector::{Sector, SECTOR};
