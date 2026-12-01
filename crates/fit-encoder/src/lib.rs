//! Writes FIT activity files as a stream, with no allocation.
//!
//! FIT (Flexible and Interoperable Data Transfer) is the binary format that sports watches and
//! bike computers record activities in, and that training services import. This crate writes
//! activity files. It does not read FIT files.
//!
//! An activity is written as it happened, as timed calls on a [`Writer`]: it starts, its
//! sessions start (one per sport, so a triathlon has five with its transitions), records
//! arrive, laps end, the timer pauses and resumes, and it ends. The encoder writes the rest:
//! timer events, every lap, session and activity message with their times, timer totals and
//! what their records add up to, and their numbering and counts.
//!
//! [`write()`] writes forward only: the header first, then each message, then the CRC. The header
//! holds the length of what follows, so the source describing the file runs twice, once to size
//! it and once to write it. A sink that can go back, such as a file or memory, takes a file in
//! one pass through [`OnePass`] instead.
//!
//! Without features the crate is `no_std` and allocates nothing. `alloc` adds `to_vec` and
//! `Vec<u8>` as a sink; `std` adds `IoSink` for `std::io::Write` and
//! `Timestamp::from_system_time`.
//!
//! This is an independent implementation from Garmin's public FIT protocol documentation and
//! the message and field numbers that FIT decoders share; it contains nothing from the FIT SDK.
//! It is not affiliated with or endorsed by Garmin; FIT and the FIT protocol are Garmin's.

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

#[cfg(feature = "alloc")]
extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod crc;
mod encoder;
mod messages;
mod types;

pub use crc::Crc;
#[cfg(feature = "alloc")]
pub use encoder::to_vec;
#[cfg(feature = "std")]
pub use encoder::IoSink;
pub use encoder::{
    size, write, Error, FnSink, Full, OnePass, Options, PatchSink, Sink, SliceSink, WriteError,
    Writer,
};
pub use messages::{Device, Record, PRODUCT_NAME_MAX};
pub use types::{Manufacturer, Position, Sport, SubSport, Timestamp, FIT_EPOCH_UNIX};
