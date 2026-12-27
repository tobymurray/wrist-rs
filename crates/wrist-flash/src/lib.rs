#![cfg_attr(not(test), no_std)]

//! The flash's layout and geometry, the image checks the loader and the updates share, the
//! glyph store's arithmetic ([`store`]), the NOR pages a store in flash writes ([`nor`]), the
//! loader's answer to unreadable flash ([`swap`]), an image sent over the console ([`update`]) and
//! the RAM it waits in ([`staging`], [`sram`]).

#[cfg(all(feature = "std", not(test)))]
extern crate std;

pub mod layout;
pub mod nor;
pub mod plan;
pub mod previous;
pub mod sram;
pub mod staging;
pub mod store;
pub mod survey;
pub mod swap;
pub mod update;
pub mod vectors;
