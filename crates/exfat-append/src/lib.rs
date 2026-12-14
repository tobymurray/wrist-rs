#![doc = include_str!("../README.md")]
#![no_std]
#![warn(missing_docs)]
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

#[cfg(test)]
extern crate std;

mod boot;
mod checksum;
mod dir;
mod entry;
mod error;
mod file;
mod le;
mod mbr;
mod upcase;
mod volume;

use core::future::Future;

pub use dir::{Dir, Entries};
pub use entry::{Entry, Timestamp};
pub use error::{Error, Refusal};
pub use file::File;
pub use mbr::{partition, Partition};
pub use volume::{Geometry, Volume};

/// The size of a sector, the unit a [`BlockDevice`] reads. The crate reads only volumes whose
/// sectors are this size.
pub const SECTOR_SIZE: usize = 512;

/// The storage under a volume: a card, a disk image or a partition of either, read a 512-byte
/// sector at a time by its logical block address.
///
/// The crate awaits one read at a time and does a bounded amount of work between reads, so a
/// read that yields to an executor keeps every call short.
pub trait BlockDevice {
    /// What a failed read reports.
    type Error;

    /// Reads the sector at `lba` into `sector`.
    fn read(
        &mut self,
        lba: u64,
        sector: &mut [u8; SECTOR_SIZE],
    ) -> impl Future<Output = Result<(), Self::Error>>;
}

impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    type Error = T::Error;

    fn read(
        &mut self,
        lba: u64,
        sector: &mut [u8; SECTOR_SIZE],
    ) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).read(lba, sector)
    }
}
