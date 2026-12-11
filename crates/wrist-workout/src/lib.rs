//! A workout's log in the watch's internal flash, and the FIT file built from it when it is
//! downloaded.
//!
//! The watch keeps what happened, not a file: an activity's header, one sample a second, and
//! markers for pause, resume, lap, stop and clock steps, in quad-words ([`format::QUAD`]).
//! [`Log`] records; [`fit::write_fit`] renders a stored activity as FIT through
//! [`fit_encoder`], reading the log twice so the header's length goes out first and the sink
//! never seeks.
//!
//! # The format
//!
//! Every quad-word is a kind byte, a payload and a CRC-16 over them, so each stands alone: a
//! reset mid-program spoils one quad-word, which reads as damaged and is skipped. A kind is
//! never `0xFF`, so erased flash is never an entry, while the payload may hold `0xFF` freely.
//!
//! - **Page header** (the first quad-word, and a copy in the last, programmed at boot if it
//!   reads erased, so that an ECC error in one loses nothing unless a reset spoiled the copy):
//!   magic `WKLG`, [`format::FORMAT_VERSION`], the page's sequence number in the ring, and the
//!   activity it continues; its CRC is seeded with the ring's size too. A page of another
//!   version or of a ring of another size is not read and is erased when the ring next needs it.
//! - **Retire mark** (in the head's free quad-words after its entries): programmed before the
//!   page after the head is erased, if that page has a header of the log's, one quad-word at a
//!   time until [`format::RETIRE_MARKS`] read back, so a reset mid-erase brings back nothing of
//!   what that page held, which is not read while one reads as a mark. One that does not read
//!   back is passed for the next; should the head run out of quad-words first, the erase goes
//!   ahead all the same.
//! - **Entries** (from the quad-word after the page header), each kind one of:
//!   - an activity's header: its number, start (Unix seconds), FIT sport and sub-sport, its
//!     [`Channels`], and the zone offset in quarter hours if known. Its kind is its format:
//!     a later format takes another kind. The quad-word after it is left erased for its
//!     archived mark;
//!   - the archived mark, programmed once when the activity has been copied off the watch or
//!     given up ([`Log::mark_archived_at`]). Anything there but erased flash marks it, so a mark
//!     a reset tore reads as marked or, cut before it changed a bit, as not;
//!   - samples: the first second's time, then up to [`format::SAMPLE_BYTES`] of one-second
//!     frames, the count in the last byte of a quad-word they do not fill. A frame is the
//!     header's channels; heart rate alone is one byte, [`NO_READING`] for a second without
//!     one. A channel added later widens the frame, and an activity with a channel a reader
//!     does not know is listed but not decoded;
//!   - markers: pause, resume, lap, stop, and closed after a reset, each with its time in
//!     seconds since the start;
//!   - a clock step: the wall clock moved by a signed number of seconds.
//!
//! Time is elapsed seconds from a clock that does not step. Every marker, clock step and
//! quad-word of samples carries its own, so a damaged quad-word moves nothing after it: its
//! seconds are missing, never misplaced. A skipped second starts a quad-word of samples, and
//! none is stored from [`format::SAMPLE_TIME_LIMIT`] on, nor any entry after
//! [`fit_encoder::DURATION_SECONDS_MAX`], where a later stop is placed. The wall clock is read
//! once, at the start; a step is recorded, never applied to durations, and rendering places the
//! activity by the clock before or after the steps ([`fit::Anchor`]).
//!
//! # The ring
//!
//! The log's pages are written in turn. The page after the newest, the head, is the oldest;
//! taking it drops every activity with entries there, never the one being recorded, which
//! instead stops with [`Error::Full`] once it fills every page (a stop always fits).
//!
//! The ring is a buffer: activities are meant to be archived elsewhere and marked. Marked
//! ones are dropped without asking. One not marked is kept under [`DropUnarchived::Refuse`]:
//! the entry that would drop it fails with [`Error::Unarchived`], so a recording stops (its
//! stop still fits) or does not start. Under [`DropUnarchived::Allow`] it is dropped and
//! counted ([`Log::dropped_unarchived`]). [`Log::headroom`] says how far a recording can go
//! before either, to warn before a start.
//!
//! # A reset
//!
//! Samples wait in RAM until a quad-word's worth, so a reset loses at most a quad-word of
//! samples; markers are programmed when they happen. At boot, [`Log::mount`] finds an
//! activity left open and closes it at its last durable sample with a closed-after-reset
//! marker, one quad-word past the last programmed, since an interrupted program may read as
//! erased and still refuse another. Programs cut that way boot after boot, one after another,
//! all read as erased and are tried again, each landing only where the flash refuses it or the
//! quad-word reads damaged. [`read::recover`] does the finding without writing.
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

pub mod dump;
#[cfg(feature = "fake")]
pub use wrist_flash::nor::fake;
pub mod fit;
pub use wrist_flash::nor as flash;
pub mod format;
mod log;
pub mod read;
pub mod record;

pub use flash::{Flash, Unreadable};
pub use format::{Channels, Header, NO_READING};
pub use log::{DropUnarchived, Durable, Error, Log, Scan, Scanned, Start, MAX_PAGES};
pub use read::{Ending, Event, Loc, Recovery, Summary};
