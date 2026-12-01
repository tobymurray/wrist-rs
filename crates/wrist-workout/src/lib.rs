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
//! - **Page header** (quad-word 0): magic `WKLG`, [`format::FORMAT_VERSION`], the page's
//!   sequence number in the ring, and the activity it continues. A page of another version is
//!   not read and is erased when the ring next needs it.
//! - **Retire mark** (the head's last quad-word): programmed before the page after the head is
//!   erased, so a reset mid-erase brings back nothing of what that page held. The log therefore
//!   needs two pages or more.
//! - **Entries** (every quad-word between), each kind one of:
//!   - an activity's header: its number, start (Unix seconds), FIT sport and sub-sport, its
//!     [`Channels`], and the zone offset in quarter hours if known. Its kind is its format:
//!     a later format takes another kind;
//!   - samples: up to a quad-word's worth of one-second frames, the count in the kind. A
//!     frame is the header's channels; heart rate alone is one byte, [`NO_READING`] for a
//!     second without one. A channel added later widens the frame, and an activity with a
//!     channel a reader does not know is listed but not decoded;
//!   - markers: pause, resume, lap, stop, closed after a reset, and sync (seconds skipped),
//!     each with its time in seconds since the start;
//!   - a clock step: the wall clock moved by a signed number of seconds.
//!
//! Time is elapsed seconds from a clock that does not step: a marker gives its time, and
//! samples follow the marker before them at one a second. The wall clock is read once, at the
//! start; a step is recorded, never applied to durations, and rendering places the activity by
//! the clock before or after the steps ([`fit::Anchor`]).
//!
//! # The ring
//!
//! The log's pages are written in turn. The page after the newest, the head, is the oldest;
//! taking it drops every activity with entries there, never the one being recorded, which
//! instead stops with [`Error::Full`] once it fills every page (a stop always fits).
//!
//! # A reset
//!
//! Samples wait in RAM until a quad-word's worth, so a reset loses at most a quad-word of
//! samples; markers are programmed when they happen. At boot, [`Log::mount`] finds an
//! activity left open and closes it at its last durable sample with a closed-after-reset
//! marker, one quad-word past the last programmed, since an interrupted program may read as
//! erased and still refuse another. [`read::recover`] does the finding without writing.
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

#[cfg(feature = "fake")]
pub mod fake;
pub mod fit;
pub mod flash;
pub mod format;
mod log;
pub mod read;

pub use flash::{Flash, Unreadable};
pub use format::{Channels, Header, NO_READING};
pub use log::{Durable, Error, Log, Start};
pub use read::{Ending, Event, Loc, Recovery, Summary};
