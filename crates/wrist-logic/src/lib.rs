#![cfg_attr(not(test), no_std)]

//! The image's decisions and device registers that need no hardware to check.

pub mod app;
pub mod alarm_editor;
pub mod buttons;
pub mod console;
pub mod crash;
pub mod debrief;
pub mod drive;
pub mod eeprom;
pub mod file_name;
pub mod gnss;
pub mod haptic;
pub mod maybe;
pub mod pages;
pub mod path;
pub mod picker;
pub mod power;
pub mod record;
pub mod screens;
pub mod time;
pub mod tuning;
pub mod wear;
pub mod workout;
