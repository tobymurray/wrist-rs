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

mod append;
mod boot;
mod checksum;
mod crc;
mod dir;
mod drive;
mod entry;
mod error;
mod file;
mod le;
mod mbr;
mod open;
mod plan;
mod recover;
mod target;
mod upcase;
mod verify;
mod volume;
mod write;

use core::future::Future;

pub use append::Appended;
pub use crc::{crc32, Crc32};
pub use dir::{Dir, Entries};
pub use entry::{Entry, Timestamp};
pub use error::{Error, Refusal};
pub use file::File;
pub use mbr::{partition, Partition};
pub use plan::{EntrySet, Plan, MAX_APPEND_LEN, MAX_APPEND_NAME};
pub use recover::{Damage, Found, Record, Undo, RECORD_LEN};
pub use target::AppendDir;
pub use verify::{Verifier, Violation};
pub use volume::{Geometry, Volume};
pub use write::{Guard, SectorWrite, Source, TooShort, WriteError, WriteKind};

/// The size of a sector, the unit a [`BlockDevice`] reads. The crate reads only volumes whose
/// sectors are this size.
pub const SECTOR_SIZE: usize = 512;

/// A device sector inside an open volume. Opening refuses a volume that ends past device
/// sector 2^32 (2 TiB), so one is 32 bits, inside the crate and wherever it names one; the
/// device's interface, a partition and where a volume is opened keep 64.
pub(crate) type Lba = u32;

/// [`SECTOR_SIZE`] as a 32-bit count.
#[allow(clippy::cast_possible_truncation, reason = "512")]
pub(crate) const SECTOR_BYTES: u32 = SECTOR_SIZE as u32;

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

/// A [`BlockDevice`] that can also be written, a 512-byte sector at a time. Only the write side
/// of the crate needs it: a volume opened over a device that is only a `BlockDevice` can never
/// write.
pub trait BlockDeviceWrite: BlockDevice {
    /// Writes `sector` to the sector at `lba`. It should return only once the sector is on the
    /// medium, not in a cache, because the crate reads back what it wrote and orders its writes
    /// for a reset at any point.
    fn write(
        &mut self,
        lba: u64,
        sector: &[u8; SECTOR_SIZE],
    ) -> impl Future<Output = Result<(), Self::Error>>;
}

impl<T: BlockDeviceWrite + ?Sized> BlockDeviceWrite for &mut T {
    fn write(
        &mut self,
        lba: u64,
        sector: &[u8; SECTOR_SIZE],
    ) -> impl Future<Output = Result<(), Self::Error>> {
        (**self).write(lba, sector)
    }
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
