//! What the pages show, and a page as the panel's bytes.

use core::ops::Range;

use inscribed_disc::{Abgr2222, Surface};

use wrist_ble::policy::status::PhoneStatus;
use wrist_logic::pages::Target;
use wrist_logic::picker::{window_start, ROWS};
use wrist_logic::power::ChargeNow;
use wrist_logic::record::Record;

use crate::glass::scene::Scene;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet};
use crate::glass::text::Glass;
use crate::glass::{blit, widgets, HEIGHT, WIDTH};
use crate::l10n::Msg;

#[allow(clippy::cast_possible_wrap)]
const W: i32 = WIDTH as i32;
#[allow(clippy::cast_possible_wrap)]
const H: i32 = HEIGHT as i32;

pub use crate::l10n::{Clock, Date, Locale, BUILT_IN, EN_GB};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "each is its own mark on the face")]
pub struct Status {
    /// `None` until the clock is set, as is `date`.
    pub clock: Option<Clock>,
    pub date: Option<Date>,
    /// Whole percent; any value.
    pub soc_pct: Option<u8>,
    /// The next alarm is within a day.
    pub alarm: bool,
    /// The alarm missed and not yet seen: its word across the top.
    pub missed: bool,
    /// The Bluetooth page has something to say.
    pub see_bluetooth: bool,
    /// A workout being recorded: Select returns to it.
    pub recording: bool,
}

/// Bit `i` set when line `i` of a screen was cut, the last bit for the eighth or any after; 0
/// when none was.
pub type Short = u8;

/// The battery's glance: `at` its place among the glances, `external` true on USB or another
/// external input.
#[must_use]
pub fn compose_battery(charge: ChargeNow, external: Option<bool>, at: Option<(usize, usize)>, look: Look) -> (Glass, Short) {
    let mut sheet = Sheet::new(look);
    sheet.strip(Place::Glances, None, at, None);
    let runs_on = external.map(|usb| if usb { Msg::BatteryOnUsb } else { Msg::BatteryOnCell });
    widgets::card(&mut sheet, &Record::battery(charge), runs_on);
    sheet.done()
}

/// What the about page shows: the image's version, build ID and CRC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct About<'a> {
    pub version: &'a str,
    /// 12 hex digits, then `-dirty` for an uncommitted tree, or a name a build was given.
    pub build: &'a str,
    /// The CRC-32 of the image's bytes, once known.
    pub crc: Option<u32>,
}

/// A firmware hash's hex digits.
pub const ID_CHARS: usize = 12;

/// What the Bluetooth page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bluetooth {
    /// The phone's link, the radio's state folded in.
    pub phone: PhoneStatus,
    /// The centrals the chip keeps keys for, if read.
    pub bonded: Option<u8>,
    /// A pairing key the watch and a central disagree about: a notice in place of the count.
    pub key: Option<KeyNotice>,
    /// The radio held after a fault: when it is tried again by itself, if the clock is set.
    pub retry: Option<Clock>,
    pub pairing: Admission,
}

impl Bluetooth {
    /// What Select on the pairing row asks for: pairing opened, or the wearer's window closed.
    /// `None` with the radio off or held, or with no bond, when pairing is open anyway; one still
    /// starting does it once up.
    #[must_use]
    pub const fn pairing_select(&self) -> Option<bool> {
        match (self.phone, self.pairing) {
            (PhoneStatus::Off | PhoneStatus::Fault { .. }, _) | (_, Admission::Open) => None,
            (_, Admission::Locked) => Some(true),
            (_, Admission::Until(_)) => Some(false),
        }
    }
}

/// Whether a phone or computer with no bond can connect and pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Locked,
    /// While there is no bond.
    Open,
    /// As the wearer opened it, until it ends.
    Until(WindowEnd),
}

/// When the wearer's pairing window ends, as the page can tell it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowEnd {
    At(Clock),
    /// The watch's clock is not set, so the page can't name the time.
    ClockUnset,
}

/// What the Bluetooth page says about a pairing key the watch and a central disagree about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyNotice {
    /// A central was refused for a key the watch no longer has.
    OldKey,
    /// A central lost its key for the watch and failed to pair again.
    LostBond,
}

/// A held button's reset into the bootloader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// Counting down: the whole seconds left.
    In(u8),
    /// Under way.
    Now,
}

/// The bytes of a row's label: a name or an address, as the radio heard it.
pub const LABEL_BYTES: usize = 20;

/// A row's text, printable ASCII.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Label {
    buf: [u8; LABEL_BYTES],
    len: u8,
}

impl Label {
    /// `s` cut to [`LABEL_BYTES`], anything but printable ASCII as `?`.
    #[must_use]
    pub fn new(s: &str) -> Self {
        let mut label = Self::default();
        for (dst, b) in label.buf.iter_mut().zip(s.bytes()) {
            *dst = if (0x20..0x7F).contains(&b) { b } else { b'?' };
            label.len += 1;
        }
        label
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..usize::from(self.len)]).unwrap_or("")
    }
}

/// A row the picker shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerRow {
    /// A sensor heard; `chosen` if it is the one wanted now.
    Sensor { label: Label, chosen: bool },
}

/// A row of the chosen sensor's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChosenRow {
    TryAgain,
    Forget,
}

/// The chosen sensor's page: its name, then what Select can do to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChosenPage {
    pub label: Label,
    /// Trying it again offered above forgetting it: only once it has stopped.
    pub try_again: bool,
    pub selected: usize,
}

/// Where the picker's scan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerScan {
    Looking,
    Done,
    Refused,
    Off,
}

/// What the picker shows: the rows around the cursor, and its scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picker {
    pub target: Target,
    pub rows: [Option<PickerRow>; ROWS],
    /// The row under the cursor, among `rows`.
    pub selected: usize,
    pub scan: PickerScan,
    /// Over the list while the chosen sensor's page is open.
    pub page: Option<ChosenPage>,
    /// Select was refused: the hint says why.
    pub held: bool,
}

impl Picker {
    /// The rows of `all` around `selected` ([`window_start`]).
    #[must_use]
    pub fn window(all: &[PickerRow], selected: usize, scan: PickerScan) -> Self {
        let start = window_start(all.len(), selected);
        let mut rows = [None; ROWS];
        for (row, r) in rows.iter_mut().zip(all.iter().skip(start)) {
            *row = Some(*r);
        }
        Self { target: Target::HeartRate, rows, selected: selected.saturating_sub(start), scan, page: None, held: false }
    }
}

/// False, drawing nothing, when `fb` is not `WIDTH * HEIGHT` bytes.
pub fn render(fb: &mut [u8], glass: &Glass) -> bool {
    if fb.len() != (WIDTH * HEIGHT) as usize {
        return false;
    }
    blit::fill(fb, 0..H, 0..W, glass.ground().0);
    for f in glass.fills().iter().flatten() {
        blit::fill(fb, f.rows.0..f.rows.1, f.columns.0..f.columns.1, f.colour.0);
    }
    if let Some(t) = glass.trace() {
        blit::trace(fb, t, &(0..H), &(0..W));
    }
    let Some(mut surface) = Surface::<Abgr2222>::round(fb, WIDTH, HEIGHT) else { return false };
    (0..glass.len()).for_each(|i| glass.draw_line(&mut surface, i));
    true
}

/// [`Scene::repaint`]; false for a buffer of the wrong size.
pub fn repaint(fb: &mut [u8], scene: &Scene, before: Option<&Scene>, columns: Range<i32>) -> bool {
    if fb.len() != (WIDTH * HEIGHT) as usize {
        return false;
    }
    scene.repaint(fb, before, columns);
    true
}
