//! The watch's pages, as bytes for the panel driver.

pub mod alarms;
pub mod art;
mod blit;
pub mod bluetooth;
pub mod dump;
pub mod face;
#[rustfmt::skip]
#[allow(clippy::doc_markdown)]
pub mod faces;
pub mod icons;
pub mod lists;
pub mod pages;
pub mod peers;
pub mod scene;
pub mod scheme;
pub mod sensor;
pub mod sheet;
pub mod stress;
pub mod system;
pub mod text;
pub mod widgets;
pub mod workout;

pub const WIDTH: u32 = 240;
pub const HEIGHT: u32 = 240;
