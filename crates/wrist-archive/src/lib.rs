//! Finished workouts, and recordings as they are made, on the watch's eMMC, and the drive a
//! computer sees them as.
//!
//! The area is a run of 512-byte sectors that is the archive's alone:
//!
//! | Sectors | What |
//! |---|---|
//! | `SUPERBLOCKS` | the superblock, twice: whose area this is, and its [`Shape`] |
//! | `INDEX` on | the workouts' [`Part`] |
//! | to the end | the captures' [`Part`], apart from it |
//!
//! Each part has an index of slots of [`SLOT_SECTORS`] sectors, then a copy of each slot's intent, a
//! sector each, then its data in units of [`UNIT_SECTORS`] sectors. Neither part writes to the other:
//! no recording, however long, costs a workout its place.
//!
//! A record is a slot and a run of whole units, both rings, the oldest records of the part going as
//! either comes round. Each sector of a slot is written once a lap, but to make one good: the intent
//! and then its copy, before the data it lets go is overwritten; the commit, once the data has been
//! read back; and the exported mark. Every sector says whose it is, its record's number and what it is,
//! under a CRC-32, so whatever else is on the card, a torn sector or a lap ago's is not taken for a
//! record.
//!
//! A cut before the intent is there changes nothing. One after it leaves a record without a
//! commit, which is never listed and is passed over by the next.
//!
//! A recording's bytes come before their number is known: a [`Growing`] part's run is taken as they
//! come, and one that a cut kept from being closed is read as far as its marks say, and never
//! written to again.
//!
//! Many use the archive, a piece of work at a time ([`Shared`]). Who writes a record has the turn to
//! ([`Turns`]), and who reads one over many pieces has it pinned.
//!
//! No one sector that does not read decides a write or stops one. An intent is read from its copy; a
//! record whose commit does not read is listed as [`Listed::Unread`], and goes in its turn. With both
//! copies of an intent gone, its slot's commit says what it can; only with that gone too, or if a
//! capture's marks say more, is what would write [`Error::Unread`], until one of them reads or
//! [`Archive::give_up_unread`] gives it up.
//!
//! A claim blanks the sectors after the first, where another owner's file system would write: while
//! the first does not say, they tell whether the area is still the archive's.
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
mod index;
mod list;
mod lock;
#[cfg(feature = "sync")]
pub mod on_demand;
#[cfg(feature = "sync")]
pub mod phone;
mod sector;
mod shape;
mod shared;
mod turns;
mod volume;
mod workout;

pub use archive::{
    blank, claim, look, Archive, Blank, Draft, End, Error, Found, Growing, Holds, New, Record,
    Room, Search, What,
};
pub use card::{Card, Sector, Unit, SECTOR};
pub use list::{
    each, mark, newest, page, page_by, Cursor, Entry, Logged, Newest, Page, Status, PAGE,
};
pub use lock::{Lock, Locked};
pub use sector::{AreaId, Capture, Facts, Raw};
pub use shape::{Part, Shape, SLOT_SECTORS, UNIT_BYTES, UNIT_SECTORS};
pub use shared::{check, next, room, Checked, ErrorOf, Listed, Shared, State};
pub use turns::{Pin, Reader, Turn, Turns};
pub use volume::{File, Volume, LABEL};
pub use workout::{keep, pass, Again, Asks, NextToKeep, NotKept, Then};
