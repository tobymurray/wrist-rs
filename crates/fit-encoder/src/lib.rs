#![doc = include_str!("../README.md")]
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
    size, write, Error, FinishError, FnSink, Full, OnePass, Options, PatchSink, Sink, SliceSink,
    WriteError, Writer,
};
pub use messages::{Altitude, Device, Exercise, Length, Pool, Record, Set, PRODUCT_NAME_MAX};
pub use types::{
    ExerciseCategory, Manufacturer, Position, Sport, SubSport, SwimStroke, Timestamp,
    FIT_EPOCH_UNIX,
};
