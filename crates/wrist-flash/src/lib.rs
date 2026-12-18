#![cfg_attr(not(test), no_std)]

//! The flash's layout and geometry, the image checks the loader and the updates share, the
//! glyph store's arithmetic ([`store`]), and the NOR pages a store in flash writes ([`nor`]).

#[cfg(all(feature = "std", not(test)))]
extern crate std;

pub mod layout;
pub mod nor;
pub mod plan;
pub mod previous;
pub mod store;
pub mod survey;
pub mod vectors;
