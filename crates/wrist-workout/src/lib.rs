//! A workout's log in the watch's internal flash, and the FIT file built from it when it is
//! downloaded.
//!
//! The watch keeps what happened, not a file: an activity's header, one sample a second, and
//! markers for pause, resume, lap, stop and clock steps, in quad-words ([`format::QUAD`]).
//! [`Log`] records; [`fit::write_fit_async`] renders a stored activity as FIT through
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
//!   reads erased; either makes the page, so that one unreadable or never written loses nothing):
//!   magic `WKLG`, [`format::FORMAT_VERSION`], the page's sequence number in the ring, and the
//!   activity it continues. A page of another version or of a ring of another size is not read
//!   and is erased when the ring next needs it.
//! - **Retire mark** (in the head's free quad-words after its entries): programmed before the
//!   page after the head is erased, if that page has a header of the log's, one quad-word at a
//!   time until [`format::RETIRE_MARKS`] read back, so a reset mid-erase brings back nothing of
//!   what that page held, which is not read while one reads as a mark. One that does not read
//!   back is passed for the next; should the head run out of quad-words first, the erase goes
//!   ahead all the same.
//! - **Entries** (from the quad-word after the page header), each kind one of:
//!   - an activity's header: its name ([`WorkoutId`]: its start in Unix seconds, and a random
//!     number), FIT sport and sub-sport, its [`Channels`], and the zone offset in quarter hours
//!     if known. Its kind is its format: another layout takes another kind. The
//!     [`format::MARKS`] quad-words after it are left erased for its marks;
//!   - a mark ([`Mark`], by [`Log::mark`]): one fact about the activity, such as the archive's
//!     record that has it, in the next of its places. One a reset tore says nothing, and the next
//!     place is used. Whether the log alone has the activity is worked out from its marks and
//!     what the archive holds now ([`Standing`]), never stored;
//!   - samples: the first second's time, then up to [`format::SAMPLE_BYTES`] of one-second
//!     frames, the count in the last byte of a quad-word they do not fill. A frame is the
//!     header's channels; heart rate alone is one byte, [`NO_READING`] for a second without
//!     one. A channel added later widens the frame, and an activity with a channel a reader
//!     does not know is listed but not decoded;
//!   - markers: pause, resume, a lap the wearer marked or one that ended by its distance, stop,
//!     and closed after a reset, each with its time in seconds since the start;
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
//! The ring is a buffer: activities are meant to be copied elsewhere and marked. One the log
//! alone has is dropped all the same, and counted ([`Log::dropped_alone`]). [`Log::headroom`] says
//! how far a recording can go before that, to warn before a start.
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
pub mod marks;
pub mod measured;
mod name;
pub mod raw;
pub mod read;
pub mod record;
pub mod route;
pub mod rowing;
pub mod sample;
pub mod track;

pub use flash::{Flash, Unreadable};
pub use format::{Channels, Header, NO_READING};
pub use log::{Durable, Error, Log, Loss, Scan, Scanned, Start, MAX_PAGES};
pub use marks::{Kept, Mark, Marks, Standing};
pub use name::{Nonce, NotAPrefix, Pick, Prefix, WorkoutId};
pub use read::{Ending, Event, Loc, Recovery, Summary};
