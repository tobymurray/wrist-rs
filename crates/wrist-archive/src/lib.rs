//! Finished workouts on the watch's eMMC, and the drive a computer sees them as.
//!
//! The area is a run of 512-byte sectors that is the archive's alone:
//!
//! | Sectors | What |
//! |---|---|
//! | `SUPERBLOCKS` | the superblock, twice: whose area this is, and its shape |
//! | `INDEX` on | the index: [`Shape::slots`] slots of [`SLOT_SECTORS`] sectors |
//! | then | the data: [`Shape::units`] units of [`UNIT_SECTORS`] sectors |
//!
//! A record is a slot and a run of whole units, both rings, the oldest records going as either
//! comes round. Each sector of a slot is written once a lap: the intent, before the data it lets
//! go is overwritten; the commit, once the data has been read back; and the exported mark. Every
//! sector says whose it is, its record's number and what it is, under a CRC-32, so whatever else
//! is on the card, a torn sector or a lap ago's is not taken for a record.
//!
//! A cut before the intent holds changes nothing. One after it leaves a record without a commit,
//! which is never listed and is passed over by the next.
//!
//! A sector of the index that does not read, on a card that does, hides the record it was the
//! intent or the commit of: the rest are listed and read. It never decides a write. While a copy
//! of the superblock, a sector the search for the newest record reads, or one of a record that
//! is asked after, marked or let go does not read, what would write returns the card's error.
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

#[cfg(any(test, feature = "std"))]
extern crate std;

mod archive;
mod card;
#[cfg(feature = "fake")]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "only tests use it"
)]
pub mod fake;
mod sector;
mod shape;
mod volume;

pub use archive::{blank, claim, look, Appending, Archive, Error, Found, New, Record, Room};
pub use card::{Card, Sector, Unit, SECTOR};
pub use sector::{AreaId, Commit, Facts, Identity};
pub use shape::{Shape, SLOT_SECTORS, UNIT_BYTES, UNIT_SECTORS};
pub use volume::{File, Volume, LABEL};
