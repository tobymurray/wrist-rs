//! The protocol a phone speaks to a [wrist-rs](https://github.com/tobymurray/wrist-rs) watch to
//! sync with it.
//!
//! The watch serves one GATT service, [`SERVICE`], and advertises its UUID:
//!
//! - [`CONTROL`]: the phone writes requests, with or without response.
//! - [`EVENTS`]: the watch notifies answers and events.
//!
//! Each side sends protobuf messages, [`ToWatch`] and [`FromWatch`], from the schema in
//! `proto/wrist_sync.proto`; clients in other languages generate their code from that file. A
//! message crosses the link in [`frame`]s. The first request on a connection is [`Hello`], and the
//! watch's [`HelloReply`] says which requests and events it has, so a client never needs a
//! firmware version to know what it may ask.
//!
//! `vectors/` holds encoded messages and frames beside what they decode to, for checking another
//! implementation against this one.

#![no_std]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

pub mod frame;

#[allow(clippy::all, clippy::pedantic, missing_docs, nonstandard_style, unused)]
#[rustfmt::skip]
mod generated;

pub use generated::wrist_::sync_::v1_::*;
pub use micropb;

use micropb::{MessageDecode, MessageEncode, PbDecoder, PbEncoder};

/// The protocol version this crate speaks.
pub const PROTOCOL: u32 = 1;

/// The sync service.
pub const SERVICE: u128 = 0xE38A_0001_0971_4718_85F6_7E29_14DE_1C94;
/// Requests, phone to watch: write and write without response.
pub const CONTROL: u128 = 0xE38A_0002_0971_4718_85F6_7E29_14DE_1C94;
/// Answers and events, watch to phone: notify.
pub const EVENTS: u128 = 0xE38A_0003_0971_4718_85F6_7E29_14DE_1C94;

/// `out` is too short for the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooShort;

/// Encodes `message` into the start of `out`, returning its length.
///
/// # Errors
///
/// [`TooShort`] if `out` cannot hold it.
pub fn encode<M: MessageEncode>(message: &M, out: &mut [u8]) -> Result<usize, TooShort> {
    let len = message.compute_size();
    let mut room = out.get_mut(..len).ok_or(TooShort)?;
    message.encode(&mut PbEncoder::new(&mut room)).map_err(|()| TooShort)?;
    Ok(len)
}

/// Decodes one message from all of `bytes`.
///
/// # Errors
///
/// The decoder's error, such as [`DecodeError::Capacity`](micropb::DecodeError::Capacity) for a
/// string longer than its field holds.
pub fn decode<M: MessageDecode + Default>(
    bytes: &[u8],
) -> Result<M, micropb::DecodeError<core::convert::Infallible>> {
    let mut message = M::default();
    message.decode(&mut PbDecoder::new(bytes), bytes.len())?;
    Ok(message)
}
