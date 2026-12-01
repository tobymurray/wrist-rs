//! Writes FIT activity files as a stream, with no allocation.
//!
//! FIT (Flexible and Interoperable Data Transfer) is the binary format that sports watches and
//! bike computers record activities in, and that training services import. This crate writes
//! the messages of an activity file: [`FileId`], [`DeviceInfo`], [`Event`], [`Record`],
//! [`Lap`], [`Session`] and [`Activity`]. It does not read FIT files.
//!
//! The [`Encoder`] writes forward only: the header first, then each message, then the CRC. The
//! header holds the length of what follows, so a file is written twice: once to
//! [`Encoder::sizer`] for its length, then to the real [`Sink`]. Every message has a fixed
//! layout, so the first pass needs the same messages, and with compressed timestamps the same
//! timestamps.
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

#[cfg(test)]
extern crate std;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod crc;
mod encoder;
mod messages;
mod types;

pub use crc::Crc;
pub use encoder::{
    file_size, Encoder, Error, FnSink, Full, Options, Sink, Sizer, SliceSink, CRC_SIZE, HEADER_SIZE,
};
pub use messages::{
    Activity, DeviceInfo, Event, FileId, Lap, Record, RecordFields, Session, PRODUCT_NAME_MAX,
};
pub use types::{FileType, Manufacturer, Sport, SubSport, Timestamp, FIT_EPOCH_UNIX};
