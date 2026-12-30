//! The watch face, composed from a [`Status`].

use core::ops::Range;

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

use incised_text::faces;
use inscribed_disc::{Abgr2222, Surface};

use crate::l10n::{Msg, TimePiece};
use crate::panel::Rotation;

use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::status::{PhoneStatus, Unreachable};
use wrist_logic::alarm_editor::{Choice, Field, Rows, Shown, View};
use wrist_logic::gnss::{Band, Gps, State as Gnss};
use wrist_logic::pages::{Kind, LogicalButton, Target, Withheld};
use wrist_logic::picker::{window_start, ROWS};
use wrist_logic::power::ChargeNow;
use wrist_logic::record::Record;
use wrist_logic::time::alarms::{Alarm, Days};
use wrist_logic::wear::{PhysicalButton, WearOrientation};
use wrist_logic::workout::{Ended, Loss, Refusal, RowerState};

use crate::glass::peers::{phone_link, Reading, Row, Sensor};
use crate::glass::symbols::{symbol, Mark, Shape, Symbol, RECORDING};

use crate::glass::scene::Scene;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet};
use crate::glass::switch::Switch;
use crate::glass::text::{fits, Font, Glass, Ground, Line, Overflow, Tint};
use crate::glass::{blit, ring, widgets, HEIGHT, RING_COLOR, RING_RUNS, WIDTH};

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
    /// The alarm's time while it is on, drawn small below the charge.
    pub alarm: Option<Clock>,
    /// The alarm ringing: its word in place of the date.
    pub ringing: bool,
    /// The alarm missed and not yet seen: its word in place of the date.
    pub missed: bool,
    /// A pointer to the Bluetooth page, in place of the alarm's time.
    pub see_bluetooth: bool,
    /// Bluetooth's glyph row, above the date.
    pub row: Row,
    /// A workout being recorded: its mark at the top.
    pub recording: bool,
    /// The receiver while the recording records a route: its pin beside the mark.
    pub route: Option<Gnss>,
}

/// One typeface's font for each kind of line.
pub struct Faces {
    pub name: &'static str,
    pub words: Font,
    pub id: Font,
    pub charge: Font,
    pub time: Font,
}

pub const POPPINS: Faces = Faces {
    name: "poppins",
    words: Font::new(&faces::POPPINS_SEMIBOLD_26_LATIN),
    id: Font::new(&faces::POPPINS_SEMIBOLD_20_ASCII),
    charge: Font::new(&faces::POPPINS_SEMIBOLD_47_NUMERIC),
    time: Font::new(&faces::POPPINS_SEMIBOLD_67_NUMERIC),
};

pub const ATKINSON: Faces = Faces {
    name: "atkinson",
    words: Font { face: &faces::ATKINSON_BOLD_28_LATIN, figures: &faces::ATKINSON_BOLD_28_FIGURES },
    id: Font::new(&faces::ATKINSON_BOLD_20_ASCII),
    charge: Font::new(&faces::ATKINSON_BOLD_52_NUMERIC),
    time: Font::new(&faces::ATKINSON_BOLD_72_NUMERIC),
};

pub const FACES: &Faces = &ATKINSON;

/// Bit `i` set when line `i` of a [`compose`] was cut, the last bit for the eighth or any after; 0
/// when none was.
pub type Short = u8;

struct Builder {
    glass: Glass,
    short: Short,
    n: u8,
}

impl Builder {
    fn new() -> Self {
        Self { glass: Glass::new(), short: 0, n: 0 }
    }

    fn at(&mut self, font: Font, baseline: i32, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        let mut line = Line::new();
        let pushed = f(&mut line);
        let placed = self.glass.put(font, baseline, &line);
        if pushed.and(placed).is_err() {
            self.short |= 1 << self.n;
        }
        self.n += 1;
    }

    /// The text `f` pushes on the first baseline, or broken at the last space that lets its start
    /// fit there and the rest on the second.
    fn wrapped(&mut self, font: Font, [first, second]: [i32; 2], f: impl FnOnce(&mut Line) -> Result<(), Overflow>) {
        let mut line = Line::new();
        let pushed = f(&mut line);
        let split = if fits(&font, first, &line) {
            None
        } else {
            line.as_str().rmatch_indices(' ').find_map(|(i, _)| {
                let (head, tail) = line.split(i)?;
                let (_, tail) = tail.split(1)?;
                fits(&font, first, &head).then_some((head, tail))
            })
        };
        let (head, tail) = split.map_or((line, None), |(head, tail)| (head, Some(tail)));
        self.at(font, first, |l| {
            *l = head;
            pushed
        });
        if let Some(tail) = tail {
            self.at(font, second, |l| {
                *l = tail;
                Ok(())
            });
        }
    }
}

const FACE_MARK: i32 = 30;
const FACE_ROW: i32 = 57;
const FACE_DATE: i32 = 84;
const FACE_TIME: i32 = 143;
const FACE_BATT: i32 = 175;
const FACE_ALARM: i32 = 205;

#[must_use]
pub fn compose(status: &Status, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    if status.recording {
        b.at(faces.words, FACE_MARK, |l| {
            l.push_verbatim(RECORDING.encode_utf8(&mut [0; 4]))?;
            match status.route {
                Some(state) => {
                    l.push_verbatim(" ")?;
                    push_symbol(l, pin(state))
                }
                None => Ok(()),
            }
        });
    }
    if !status.row.is_empty() {
        b.at(faces.words, FACE_ROW, |l| push_row(l, locale, &status.row));
    }
    b.at(faces.words, FACE_DATE, |l| match status.date {
        _ if status.ringing => locale.message(l, Msg::FaceAlarmRinging),
        _ if status.missed => locale.message(l, Msg::FaceAlarmMissed),
        Some(d) if d.named() => locale.date(l, d),
        Some(_) => locale.message(l, Msg::FaceDateInvalid),
        None => locale.message(l, Msg::FaceSetTime),
    });
    b.at(faces.time, FACE_TIME, |l| match status.clock {
        Some(c) => locale.time(l, c),
        None => locale.message(l, Msg::FaceTimeUnset),
    });
    b.at(faces.words, FACE_BATT, |l| push_percent(l, locale, status.soc_pct));
    if status.see_bluetooth {
        b.at(faces.id, FACE_ALARM, |l| locale.message(l, Msg::BluetoothSeePage));
    } else if let Some(alarm) = status.alarm {
        b.at(faces.id, FACE_ALARM, |l| locale.time(l, alarm));
    }
    (b.glass, b.short)
}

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

const TITLE: i32 = 79;
const ABOUT_NAME: i32 = 109;
const ABOUT_VERSION: i32 = 137;
const ABOUT_BUILD: i32 = 160;
const ABOUT_SUFFIX: i32 = 180;
const ABOUT_CRC: i32 = 202;
/// A firmware hash's hex digits.
pub const ID_CHARS: usize = 12;

/// The version, and the build ID in upper case; a suffix after the ID's first twelve characters
/// goes on a line of its own, and the CRC on the next.
#[must_use]
pub fn compose_about(a: &About<'_>, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    b.at(faces.words, TITLE, |l| locale.message(l, Msg::AboutTitle));
    b.at(faces.words, ABOUT_NAME, |l| locale.message(l, Msg::AboutProduct));
    b.at(faces.words, ABOUT_VERSION, |l| l.push_verbatim(a.version));
    let split = a.build.char_indices().nth(ID_CHARS).map_or(a.build.len(), |(i, _)| i);
    let (id, rest) = a.build.split_at(split);
    b.at(faces.id, ABOUT_BUILD, |l| push_upper(l, id));
    if !rest.is_empty() {
        b.at(faces.id, ABOUT_SUFFIX, |l| push_upper(l, rest.strip_prefix('-').unwrap_or(rest)));
    }
    if let Some(crc) = a.crc {
        let mut text = *b"CRC 00000000";
        for (i, digit) in text[4..].iter_mut().enumerate() {
            *digit = b"0123456789ABCDEF"[(crc >> (28 - 4 * i) & 0xF) as usize];
        }
        let at = if rest.is_empty() { ABOUT_SUFFIX } else { ABOUT_CRC };
        b.at(faces.id, at, |l| l.push_verbatim(core::str::from_utf8(&text).unwrap_or("")));
    }
    (b.glass, b.short)
}

const SYSTEM_WEAR: i32 = 117;
const SYSTEM_CHANGE: [i32; 2] = [152, 176];
/// With the receiver's band: the wear, its change and the band.
const SYSTEM_WITH_BAND: (i32, [i32; 2], [i32; 2]) = (106, [132, 153], [178, 200]);

/// What the system page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct System {
    pub wear: WearOrientation,
    /// The receiver's band, on a watch with the receiver.
    pub gps: Option<Gps>,
}

/// How the watch is worn, and under it the corner of the picture whose button, Select, changes
/// it; then the receiver's band, if it is there, and what a long Select changes it to.
#[must_use]
pub fn compose_system(system: &System, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let wear = system.wear;
    let (wear_at, change_at, band_at) = match system.gps {
        Some(_) => SYSTEM_WITH_BAND,
        None => (SYSTEM_WEAR, SYSTEM_CHANGE, [0; 2]),
    };
    let mut b = Builder::new();
    b.at(faces.words, TITLE, |l| locale.message(l, Msg::SystemTitle));
    b.at(faces.words, wear_at, |l| {
        locale.message(
            l,
            match wear {
                WearOrientation::LeftWrist => Msg::SystemWearLeft,
                WearOrientation::RightWristMirrored => Msg::SystemWearRight,
                WearOrientation::Inverted180 => Msg::SystemWearInverted,
            },
        )
    });
    let change = match wear.drawn_for(LogicalButton::Select) {
        PhysicalButton::TopLeft => Msg::SystemChangeTopLeft,
        PhysicalButton::TopRight => Msg::SystemChangeTopRight,
        PhysicalButton::BottomLeft => Msg::SystemChangeBottomLeft,
        PhysicalButton::BottomRight => Msg::SystemChangeBottomRight,
    };
    b.wrapped(faces.id, change_at, |l| locale.message(l, change));
    if let Some(gps) = system.gps {
        let (msg, tint) = match (gps.chosen, gps.later()) {
            (Band::Dual, false) => (Msg::SystemGpsDual, Tint::Ink),
            (Band::L1, false) => (Msg::SystemGpsL1, Tint::Ink),
            (Band::Dual, true) => (Msg::SystemGpsDualNext, Tint::Amber),
            (Band::L1, true) => (Msg::SystemGpsL1Next, Tint::Amber),
        };
        b.wrapped(faces.id, band_at, |l| l.tinted(tint, |l| locale.message(l, msg)));
    }
    (b.glass, b.short)
}

/// What the Bluetooth page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bluetooth {
    /// The phone's link, the radio's state folded in: the page's switch or a pairing's digits,
    /// its state's word and the rune beside it all come from it, so they never disagree.
    pub phone: PhoneStatus,
    /// The centrals the chip keeps keys for, if read.
    pub bonded: Option<u8>,
    /// A pairing key the watch and a central disagree about: a notice in place of the count.
    pub key: Option<KeyNotice>,
    /// The radio held after a fault: when it is tried again by itself, if the clock is set.
    pub retry: Option<Clock>,
    pub pairing: Admission,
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

const BT_TITLE: i32 = 66;
const BT_BONDED: i32 = crate::glass::switch::BELOW + 26;
const BT_STATE: i32 = 104;
/// Within the switch's rows.
const BT_OVER: i32 = 124;
const BT_DIGITS: i32 = 150;
const BT_HINT: i32 = 176;
const BT_HINT_2: i32 = 198;

/// The word for the phone's link on the Bluetooth page, beside its rune.
#[must_use]
pub const fn phone_word(phone: PhoneStatus, pairing: Admission) -> Msg {
    match phone {
        PhoneStatus::Off => Msg::BluetoothOff,
        PhoneStatus::Unreachable { reason: Unreachable::Starting, .. } => Msg::BluetoothStarting,
        PhoneStatus::Unreachable { .. } => Msg::BluetoothOn,
        PhoneStatus::Discoverable { .. } if matches!(pairing, Admission::Locked) => Msg::BluetoothBondedOnly,
        PhoneStatus::Discoverable { .. } => Msg::BluetoothDiscoverable,
        PhoneStatus::Securing | PhoneStatus::Unsecured { .. } => Msg::BluetoothConnecting,
        PhoneStatus::Pairing { .. } => Msg::BluetoothPairing,
        PhoneStatus::Connected => Msg::BluetoothSecure,
        PhoneStatus::Fault { .. } => Msg::BluetoothFailed,
    }
}

/// A switch for the radio, the phone's link under it in a word beside its rune as the face shows
/// it (or would, at rest) and the centrals bonded, or until when a new one can pair; while pairing, the six digits and what to do
/// with them instead.
#[must_use]
pub fn compose_bluetooth(bt: &Bluetooth, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    bluetooth(bt, None, locale, faces)
}

/// The Bluetooth page while Select is not the radio's switch
/// ([`wrist_logic::pages::Nav::withheld`]): no switch, and in its place, once the pairing is
/// over, that it is.
#[must_use]
pub fn compose_bluetooth_withheld(bt: &Bluetooth, why: Withheld, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    bluetooth(bt, Some(why), locale, faces)
}

fn bluetooth(bt: &Bluetooth, withheld: Option<Withheld>, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    let rune = phone_link(bt.phone).map(|l| l.symbol);
    let state = phone_word(bt.phone, bt.pairing);
    let held = matches!(bt.phone, PhoneStatus::Fault { .. });
    if let Some(ask) = bt.phone.ask() {
        let (Ask::Compare(value) | Ask::Passkey(value)) = ask;
        b.at(faces.words, TITLE, |l| locale.message(l, Msg::BluetoothTitle));
        b.at(faces.words, BT_STATE, |l| beside(l, rune, |l| locale.message(l, state)));
        b.at(faces.charge, BT_DIGITS, |l| l.push_verbatim(value.digits().as_str()));
        if let Ask::Compare(_) = ask {
            b.at(faces.id, BT_HINT, |l| locale.message(l, Msg::BluetoothSelectMatches));
            b.at(faces.id, BT_HINT_2, |l| locale.message(l, Msg::BluetoothBackNoMatch));
        } else {
            b.at(faces.id, BT_HINT, |l| locale.message(l, Msg::BluetoothTypePasskey));
        }
    } else {
        if withheld.is_none() {
            b.glass.set_switch(match bt.phone {
                PhoneStatus::Off => Switch::Off,
                PhoneStatus::Unreachable { reason: Unreachable::Starting, .. } => Switch::Moving,
                // Held after a fault, the radio is still wanted: Select turns it off.
                _ => Switch::On,
            });
        }
        b.at(faces.words, BT_TITLE, |l| locale.message(l, Msg::BluetoothTitle));
        if withheld == Some(Withheld::Over) {
            b.at(faces.words, BT_OVER, |l| locale.message(l, Msg::BluetoothPairingOver));
        }
        b.at(faces.words, crate::glass::switch::BELOW, |l| beside(l, rune, |l| locale.message(l, state)));
        if let Some(at) = bt.retry.filter(|_| held) {
            b.at(faces.id, BT_BONDED, |l| {
                locale.message(l, Msg::BluetoothRetry)?;
                l.push_verbatim(" ")?;
                locale.time(l, at)
            });
        } else if let Some(key) = bt.key {
            b.at(faces.id, BT_BONDED, |l| {
                locale.message(l, match key {
                    KeyNotice::OldKey => Msg::BluetoothOldKey,
                    KeyNotice::LostBond => Msg::BluetoothLostBond,
                })
            });
        } else if let Admission::Until(by) = bt.pairing {
            b.at(faces.id, BT_BONDED, |l| match by {
                WindowEnd::At(by) => {
                    locale.message(l, Msg::BluetoothPairBy)?;
                    l.push_verbatim(" ")?;
                    locale.time(l, by)
                }
                WindowEnd::ClockUnset => locale.message(l, Msg::BluetoothPairingOpen),
            });
        } else if let Some(n) = bt.bonded {
            b.at(faces.id, BT_BONDED, |l| locale.message(l, Msg::BluetoothBonded { n: u32::from(n) }));
        }
    }
    (b.glass, b.short)
}

/// `symbol` in its colour.
fn push_symbol(line: &mut Line, symbol: Symbol) -> Result<(), Overflow> {
    let mut buf = [0u8; 4];
    line.tinted(symbol.tint, |l| l.push_verbatim(symbol.char().encode_utf8(&mut buf)))
}

/// What `f` pushes, after `symbol` if there is one.
fn beside(line: &mut Line, symbol: Option<Symbol>, f: impl FnOnce(&mut Line) -> Result<(), Overflow>) -> Result<(), Overflow> {
    if let Some(symbol) = symbol {
        push_symbol(line, symbol)?;
        line.push_verbatim(" ")?;
    }
    f(line)
}

/// The phone's symbol, then each peripheral's with its reading, grey once it is not current.
fn push_row(line: &mut Line, locale: &Locale, row: &Row) -> Result<(), Overflow> {
    let mut buf = [0u8; 4];
    let mut first = true;
    let mut gap = |line: &mut Line| if core::mem::replace(&mut first, false) { Ok(()) } else { line.push_verbatim("  ") };
    if let Some(rune) = row.phone {
        gap(line)?;
        push_symbol(line, rune)?;
    }
    for peer in row.peers.iter().flatten() {
        gap(line)?;
        line.push_verbatim(symbol(peer.shape, peer.mark).encode_utf8(&mut buf))?;
        if peer.value.is_some() {
            line.push_verbatim(" ")?;
        }
        match peer.value {
            Some((value, true)) => locale.message(line, Msg::FaceReading { value: u32::from(value) })?,
            Some((value, false)) => line.dimmed(|l| locale.message(l, Msg::FaceReading { value: u32::from(value) }))?,
            None => {}
        }
    }
    Ok(())
}

const SENSOR_SYMBOL: i32 = 52;
const SENSOR_VALUE: i32 = 125;
const SENSOR_UNIT: i32 = 157;
const SENSOR_STATE: [i32; 2] = [118, 148];
const SENSOR_HINT: [i32; 2] = [182, 204];

/// Its symbol as the face's row shows it, over its title, which leaves no room for it beside; a
/// sensor's reading in large figures, with what is wrong or its unit under it; or what it is
/// doing; then what the wearer can do, or a stale reading's age.
#[must_use]
pub fn compose_sensor(sensor: &Sensor, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    if let Some(symbol) = sensor.symbol {
        b.at(faces.words, SENSOR_SYMBOL, |l| push_symbol(l, symbol));
    }
    b.at(faces.words, TITLE, |l| locale.message(l, sensor.title));
    if let Some(Reading { value, stale_s }) = sensor.reading {
        let value = |l: &mut Line| locale.message(l, Msg::FaceReading { value: u32::from(value) });
        if stale_s.is_some() {
            b.at(faces.charge, SENSOR_VALUE, |l| l.dimmed(value));
        } else {
            b.at(faces.charge, SENSOR_VALUE, value);
        }
        // Under the value what is wrong with it, else its unit, grey with it once stale.
        match (sensor.state, sensor.unit) {
            (Some(state), _) => b.at(faces.words, SENSOR_UNIT, |l| locale.message(l, state)),
            (None, Some(unit)) if stale_s.is_some() => b.at(faces.words, SENSOR_UNIT, |l| l.dimmed(|l| locale.message(l, unit))),
            (None, Some(unit)) => b.at(faces.words, SENSOR_UNIT, |l| locale.message(l, unit)),
            (None, None) => {}
        }
        // A stale reading's age always takes the hint's first line, so it never moves.
        if let Some(s) = stale_s {
            b.at(faces.id, SENSOR_HINT[0], |l| l.dimmed(|l| locale.message(l, Msg::SensorAge { s })));
            return (b.glass, b.short);
        }
    } else if let Some(state) = sensor.state {
        b.wrapped(faces.words, SENSOR_STATE, |l| locale.message(l, state));
    }
    if let Some(hint) = sensor.hint {
        b.wrapped(faces.id, SENSOR_HINT, |l| locale.message(l, hint));
    }
    (b.glass, b.short)
}

/// The title of a sport's workout page.
#[must_use]
pub const fn sport_title(sport: Kind) -> Msg {
    match sport {
        Kind::Cardio => Msg::WorkoutTitle,
        Kind::Squash => Msg::WorkoutSquashTitle,
        Kind::Volleyball => Msg::WorkoutVolleyballTitle,
        Kind::Rowing => Msg::WorkoutRowingTitle,
    }
}

/// What the workout page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Workout {
    /// The kind being recorded, or the kind this page starts while idle.
    pub title: Kind,
    /// The PM5 indoor rowing records from; `None` for the other sports.
    pub rower: Option<RowerState>,
    /// The strap's symbol as the face's row shows it.
    pub symbol: Option<Symbol>,
    /// The strap's current heart rate.
    pub bpm: Option<u16>,
    /// What the strap is doing, shown without a heart rate.
    pub state: Option<Msg>,
    pub recording: Recording,
    /// A finished workout failed to be archived, said in place of the room for the next.
    pub unarchived: bool,
    /// The minutes until the recording fills the log, once near.
    pub full_in: Option<u32>,
    /// What the log lost of the recording.
    pub loss: Option<Loss>,
}

/// Whether the next recording takes a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextRoute {
    Off,
    /// The receiver, while it looks for its fix ahead of the start.
    On(Option<Gnss>),
}

/// A workout being recorded, or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recording {
    /// None is: the seconds one records before the log drops one it alone has, if the log is
    /// there, why a start tried from the page is refused, and whether the next records a route,
    /// if the page offers one.
    Ready { room_s: Option<u32>, refused: Option<Refusal>, route: Option<NextRoute> },
    /// None is, and a start warned that the log has room for about `left` more before it drops
    /// one it alone has.
    Warning { left: u32 },
    /// Since the start, the stop's confirmation asked, and the receiver, if it records a route.
    Running { elapsed_s: u32, laps: u32, confirm: bool, route: Option<Gnss> },
    /// None is, and the wearer has not yet seen how the last ended.
    Ended(Ended),
}

/// The receiver's pin: hollow until a fix, solid with one, amber once lost or not answering.
const fn pin(state: Gnss) -> Symbol {
    let (mark, tint) = match state {
        Gnss::Starting | Gnss::Searching { .. } => (Mark::Hollow, Tint::Ink),
        Gnss::Fixed { .. } => (Mark::Solid, Tint::Ink),
        Gnss::Lost { .. } | Gnss::Silent => (Mark::Hollow, Tint::Amber),
    };
    Symbol { shape: Shape::Gps, mark, tint }
}

/// The receiver in words, amber until it has a fix.
fn push_gnss(line: &mut Line, locale: &Locale, state: Gnss) -> Result<(), Overflow> {
    let (msg, tint) = match state {
        Gnss::Starting => (Msg::WorkoutGpsStarting, Tint::Amber),
        Gnss::Searching { s } => match hms(s) {
            [0, m, s] => (Msg::WorkoutGpsSearching { m, s }, Tint::Amber),
            [h, m, s] => (Msg::WorkoutGpsSearchingHours { h, m, s }, Tint::Amber),
        },
        Gnss::Fixed { sats: Some(sats) } => (Msg::WorkoutGpsFix { sats: u32::from(sats.get()) }, Tint::Ink),
        Gnss::Fixed { sats: None } => (Msg::WorkoutGpsFixUncounted, Tint::Ink),
        Gnss::Lost { s } => match hms(s) {
            [0, m, s] => (Msg::WorkoutGpsLost { m, s }, Tint::Amber),
            [h, m, s] => (Msg::WorkoutGpsLostHours { h, m, s }, Tint::Amber),
        },
        Gnss::Silent => (Msg::WorkoutGpsNotAnswering, Tint::Amber),
    };
    line.tinted(tint, |l| locale.message(l, msg))
}

impl Workout {
    /// The strap as the sensor page has it: its heart rate while current, else what it is doing.
    #[must_use]
    pub fn of(sensor: &Sensor, recording: Recording) -> Self {
        let bpm = sensor.reading.filter(|r| r.stale_s.is_none()).map(|r| r.value);
        Self { title: Kind::Cardio, rower: None, symbol: sensor.symbol, bpm, state: sensor.state, recording, unarchived: false, full_in: None, loss: None }
    }

    /// The same page under `title`.
    #[must_use]
    pub const fn titled(self, title: Kind) -> Self {
        Self { title, ..self }
    }

    /// The same page with the PM5 its sport records from, if it records one.
    #[must_use]
    pub const fn with_rower(self, rower: Option<RowerState>) -> Self {
        Self { rower, ..self }
    }

    /// The same page with a finished workout not archived, or not.
    #[must_use]
    pub const fn with_unarchived(self, unarchived: bool) -> Self {
        Self { unarchived, ..self }
    }

    /// The same page with the minutes until the recording fills the log, if near.
    #[must_use]
    pub const fn with_full_in(self, full_in: Option<u32>) -> Self {
        Self { full_in, ..self }
    }

    #[must_use]
    pub const fn with_loss(self, loss: Option<Loss>) -> Self {
        Self { loss, ..self }
    }
}

fn rower_message(state: RowerState) -> Msg {
    match state {
        RowerState::Unselected => Msg::WorkoutConnectRower,
        RowerState::RadioOff => Msg::SensorRadioOff,
        RowerState::Connecting => Msg::WorkoutRowerConnecting,
        RowerState::Connected => Msg::WorkoutRowerConnected,
        RowerState::Failed => Msg::WorkoutRowerFailed,
    }
}

fn rower_hint(state: RowerState) -> Msg {
    match state {
        RowerState::Unselected | RowerState::RadioOff => Msg::WorkoutSelectConnects,
        RowerState::Connecting => Msg::WorkoutRowerWait,
        RowerState::Connected => Msg::WorkoutSelectStarts,
        RowerState::Failed => Msg::WorkoutRowerRetry,
    }
}

const WORKOUT_HEART: [i32; 2] = [115, 143];
const WORKOUT_ROOM: i32 = 172;
const WORKOUT_HINT: i32 = 198;
/// While the next can record a route: the heart rate, the room, the route's hint and Select's.
const WORKOUT_READY_ROUTE: ([i32; 2], i32, [i32; 2], i32) = ([106, 134], 157, [174, 194], 214);
const WORKOUT_ELAPSED: i32 = 130;
const WORKOUT_HEART_RUNNING: i32 = 162;
const WORKOUT_LAPS: i32 = 188;
const WORKOUT_HOLD: i32 = 210;
/// While a route records: the time, the receiver, the heart rate, the laps and how to stop.
const WORKOUT_ROUTE: [i32; 5] = [120, 142, 170, 192, 212];
const WORKOUT_STOP: i32 = 124;
const WORKOUT_ANSWER: [i32; 2] = [158, 182];

/// The strap's symbol over the title, and the receiver's while it is on; before a workout the
/// strap, the room for one or that one was not archived, and what Select does or why it did not,
/// or once Select warned, the room for more;
/// during one the time since it started, the receiver if it records a route, the heart rate, the
/// laps and how to stop it, or in its place that the log is nearly full or not saving; once Select is
/// held, the stop's question; after one whose end is not yet seen, how it ended.
#[must_use]
pub fn compose_workout(w: &Workout, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    // Indoor rowing names its PM5 where the strap's symbol and state would be.
    let rower = w.rower;
    let rowing = rower.is_some();
    let pin = match w.recording {
        Recording::Running { route: Some(state), .. } | Recording::Ready { route: Some(NextRoute::On(Some(state))), .. } => Some(pin(state)),
        _ => None,
    };
    match (pin, w.symbol.filter(|_| !rowing)) {
        (Some(pin), strap) => b.at(faces.words, SENSOR_SYMBOL, |l| beside(l, strap, |l| push_symbol(l, pin))),
        (None, Some(symbol)) => b.at(faces.words, SENSOR_SYMBOL, |l| push_symbol(l, symbol)),
        (None, None) => {}
    }
    // After a reset the sport that ended is no longer known.
    let title = if matches!(w.recording, Recording::Ended(_)) { Msg::WorkoutTitle } else { sport_title(w.title) };
    let mut line = Line::new();
    let font = if locale.message(&mut line, title).is_ok() && fits(&faces.words, TITLE, &line) { faces.words } else { faces.id };
    b.at(font, TITLE, |l| locale.message(l, title));
    // While recording the symbol alone says what the strap is doing, as on the face.
    let heart = |state: Option<Msg>| {
        move |l: &mut Line| match (w.bpm, state, rower) {
            (_, _, Some(rower @ (RowerState::Unselected | RowerState::RadioOff | RowerState::Connecting | RowerState::Failed))) => locale.message(l, rower_message(rower)),
            (None, _, Some(RowerState::Connected)) => locale.message(l, Msg::WorkoutRowerConnected),
            (Some(bpm), _, _) => locale.message(l, Msg::WorkoutBpm { bpm: u32::from(bpm) }),
            (None, Some(state), None) => locale.message(l, state),
            (None, None, None) => locale.message(l, Msg::WorkoutNoHeartRate),
        }
    };
    match w.recording {
        Recording::Ready { room_s, refused, route } => {
            let (heart_at, room_at, gps_at, hint_at) = match route {
                Some(_) => WORKOUT_READY_ROUTE,
                None => (WORKOUT_HEART, WORKOUT_ROOM, [0; 2], WORKOUT_HINT),
            };
            match rower {
                Some(rower) => b.wrapped(faces.words, heart_at, |l| locale.message(l, rower_message(rower))),
                None => b.wrapped(faces.words, heart_at, heart(w.state)),
            }
            if rower == Some(RowerState::Connecting) {
                b.at(faces.id, heart_at[1], |l| locale.message(l, Msg::WorkoutRowerBack));
            }
            if w.unarchived {
                b.at(faces.id, room_at, |l| l.tinted(Tint::Amber, |l| locale.message(l, Msg::WorkoutArchiveFailed)));
            } else if let Some(s) = room_s {
                b.at(faces.id, room_at, |l| locale.message(l, Msg::WorkoutRoom { h: s / 3600, m: s / 60 % 60 }));
            }
            if let Some(next) = route {
                b.wrapped(faces.id, gps_at, |l| locale.message(l, if next == NextRoute::Off { Msg::WorkoutGpsOff } else { Msg::WorkoutGpsOn }));
            }
            b.at(faces.id, hint_at, |l| match refused {
                None => locale.message(l, rower.map_or(Msg::WorkoutSelectStarts, rower_hint)),
                Some(why) => l.tinted(Tint::Amber, |l| {
                    locale.message(l, match why {
                        Refusal::Clock => Msg::WorkoutSetClock,
                        Refusal::Rower(state) => rower_hint(state),
                        Refusal::Log => Msg::WorkoutLogFailed,
                    })
                }),
            });
        }
        Recording::Warning { left } => {
            b.at(faces.words, WORKOUT_STOP, |l| match left {
                0 => locale.message(l, Msg::WorkoutRoomNone),
                n => locale.message(l, Msg::WorkoutRoomFor { n }),
            });
            b.wrapped(faces.id, WORKOUT_ANSWER, |l| {
                l.tinted(Tint::Amber, |l| locale.message(l, if left == 0 { Msg::WorkoutOldestNotUploadedLost } else { Msg::WorkoutOldestLost }))
            });
            b.at(faces.id, WORKOUT_HOLD, |l| locale.message(l, Msg::WorkoutSelectStartsAnyway));
        }
        Recording::Running { confirm: true, .. } => {
            b.at(faces.words, WORKOUT_STOP, |l| locale.message(l, Msg::WorkoutStop));
            b.at(faces.id, WORKOUT_ANSWER[0], |l| locale.message(l, Msg::WorkoutSelectStops));
            b.at(faces.id, WORKOUT_ANSWER[1], |l| locale.message(l, Msg::WorkoutBackKeepsGoing));
        }
        Recording::Running { elapsed_s, laps, confirm: false, route } => {
            let [elapsed, gnss, heart_at, laps_at, hold] = match route {
                Some(_) => WORKOUT_ROUTE,
                None => [WORKOUT_ELAPSED, 0, WORKOUT_HEART_RUNNING, WORKOUT_LAPS, WORKOUT_HOLD],
            };
            let mut line = Line::new();
            let font = if push_elapsed(&mut line, elapsed_s).is_ok() && fits(&faces.charge, elapsed, &line) { faces.charge } else { faces.words };
            b.at(font, elapsed, |l| push_elapsed(l, elapsed_s));
            if let Some(state) = route {
                b.at(faces.id, gnss, |l| push_gnss(l, locale, state));
            }
            let heart_font = match (rower, w.bpm) {
                (Some(RowerState::Connected), Some(_)) | (None, _) => faces.words,
                (Some(_), _) => faces.id,
            };
            b.at(heart_font, heart_at, heart(None));
            let (tint, over, under) = laps_and_log(w, Msg::WorkoutLaps { n: laps });
            b.at(faces.id, laps_at, |l| l.tinted(tint, |l| locale.message(l, over)));
            b.at(faces.id, hold, |l| locale.message(l, under));
        }
        Recording::Ended(why) => say_ended(&mut b, why, locale, faces),
    }
    (b.glass, b.short)
}

/// The two lines under the heart rate, and the first one's tint.
const fn laps_and_log(w: &Workout, laps: Msg) -> (Tint, Msg, Msg) {
    match (w.loss, w.full_in) {
        (Some(Loss::Now), _) => (Tint::Amber, Msg::WorkoutNotSaving, laps),
        (_, Some(m)) => (Tint::Amber, Msg::WorkoutFullIn { m }, laps),
        (Some(Loss::Earlier), None) => (Tint::Amber, Msg::WorkoutPartNotSaved, laps),
        (None, None) => (Tint::Ink, laps, Msg::WorkoutHoldToStop),
    }
}

fn say_ended(b: &mut Builder, why: Ended, locale: &Locale, faces: &Faces) {
    let (why, kept) = match why {
        Ended::Full => (Msg::WorkoutRoomNone, Msg::WorkoutEnded),
        Ended::Lost => (Msg::WorkoutSaveFailed, Msg::WorkoutEndedLost),
        Ended::Cut => (Msg::WorkoutCut, Msg::WorkoutEndedCut),
    };
    b.at(faces.words, WORKOUT_STOP, |l| locale.message(l, why));
    b.wrapped(faces.id, WORKOUT_ANSWER, |l| l.tinted(Tint::Amber, |l| locale.message(l, kept)));
    b.at(faces.id, WORKOUT_HOLD, |l| locale.message(l, Msg::WorkoutSelectCloses));
}

/// A held button's reset into the bootloader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// Counting down: the whole seconds left.
    In(u8),
    /// Under way.
    Now,
}

const RESTART_IN: i32 = 92;
const RESTART_SECONDS: i32 = 145;
const RESTART_LET_GO: i32 = 182;
const RESTARTING: i32 = 112;
const RESTARTING_HINT: [i32; 2] = [158, 182];

/// The whole screen as a held button counts down to its reset, and as the reset comes, the
/// panel turned by `rotation`.
#[must_use]
pub fn compose_restart(r: Restart, rotation: Rotation, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    match r {
        Restart::In(s) => {
            b.at(faces.words, RESTART_IN, |l| locale.message(l, Msg::RestartingIn));
            b.at(faces.charge, RESTART_SECONDS, |l| crate::l10n::Sink::number(l, u32::from(s)));
            b.at(faces.id, RESTART_LET_GO, |l| locale.message(l, Msg::RestartingLetGo));
        }
        Restart::Now => {
            b.at(faces.words, RESTARTING, |l| locale.message(l, Msg::Restarting));
            let hint = match rotation {
                Rotation::Upright => Msg::RestartingKeepHolding,
                Rotation::Half => Msg::RestartingKeepHoldingTurned,
            };
            b.wrapped(faces.id, RESTARTING_HINT, |l| locale.message(l, hint));
        }
    }
    (b.glass, b.short)
}

/// Seconds as hours, minutes and seconds.
const fn hms(s: u32) -> [u32; 3] {
    [s / 3600, s / 60 % 60, s % 60]
}

/// `h:mm:ss`, in figures so a digit that stays keeps its place.
fn push_elapsed(line: &mut Line, s: u32) -> Result<(), Overflow> {
    use crate::l10n::Sink;
    let [h, m, s] = hms(s);
    line.number(h)?;
    for v in [m, s] {
        line.text(":")?;
        line.two_digits(u8::try_from(v).unwrap_or(0))?;
    }
    Ok(())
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

const PICKER_ROW: [i32; ROWS] = [110, 136, 162];
const PICKER_HINT: i32 = 190;

/// The sensors heard, under them what Select does or that the scan still looks, and over them the
/// chosen sensor's page once Select opened it.
#[must_use]
pub fn compose_picker(p: &Picker, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    if let Some(page) = p.page {
        b.at(faces.words, TITLE, |l| locale.message(l, match p.target { Target::HeartRate => Msg::SensorTitleHeartRate, Target::Rower => Msg::PickerRowerTitle }));
        // Its whole name: the page is only ever the chosen one's, so it needs no symbol.
        b.at(faces.id, PICKER_ROW[0], |l| l.push_verbatim(page.label.as_str()));
        let rows: &[ChosenRow] = if page.try_again { &[ChosenRow::TryAgain, ChosenRow::Forget] } else { &[ChosenRow::Forget] };
        for (i, (row, baseline)) in rows.iter().zip(&PICKER_ROW[1..]).enumerate() {
            let msg = match row {
                ChosenRow::TryAgain => Msg::PickerTryAgain,
                ChosenRow::Forget => Msg::PickerForget,
            };
            cursor_row(&mut b, faces, *baseline, i == page.selected, |l| locale.message(l, msg));
        }
        b.at(faces.id, PICKER_HINT, |l| locale.message(l, if p.held { Msg::PickerHeld } else { Msg::PickerBackToList }));
        return (b.glass, b.short);
    }
    b.at(faces.words, TITLE, |l| locale.message(l, match p.target { Target::HeartRate => Msg::PickerTitle, Target::Rower => Msg::PickerRowerTitle }));
    if p.rows.iter().all(Option::is_none) {
        let (state, hint) = match p.scan {
            PickerScan::Looking => (Msg::PickerLooking, None),
            PickerScan::Done => (Msg::PickerNoneFound, Some(Msg::PickerLookAgain)),
            PickerScan::Refused | PickerScan::Off => (Msg::PickerRefused, Some(Msg::PickerLookAgain)),
        };
        b.at(faces.id, PICKER_ROW[0], |l| locale.message(l, state));
        if let Some(hint) = hint {
            b.at(faces.id, PICKER_ROW[1], |l| locale.message(l, hint));
        }
        return (b.glass, b.short);
    }
    for (i, (row, baseline)) in p.rows.iter().zip(PICKER_ROW).enumerate() {
        let Some(PickerRow::Sensor { label, chosen }) = *row else { continue };
        cursor_row(&mut b, faces, baseline, i == p.selected, |l| if chosen && p.target == Target::HeartRate { chosen_label(l, label) } else { l.push_verbatim(label.as_str()) });
    }
    let hint = match p.scan {
        _ if p.held => Msg::PickerHeld,
        PickerScan::Looking => Msg::PickerLooking,
        PickerScan::Done | PickerScan::Refused => Msg::PickerSelectChooses,
        PickerScan::Off => Msg::PickerLookAgain,
    };
    b.at(faces.id, PICKER_HINT, |l| locale.message(l, hint));
    (b.glass, b.short)
}

const ALARM_TIME: i32 = 143;
const ALARM_DAYS: i32 = 175;
const ALARM_HINT: i32 = 205;

fn days_name(days: Days) -> Msg {
    match days {
        Days::ONCE => Msg::AlarmsOnce,
        Days::EVERY_DAY => Msg::AlarmsEveryDay,
        Days::WEEKDAYS => Msg::AlarmsWeekdays,
        Days::WEEKENDS => Msg::AlarmsWeekends,
        _ => Msg::AlarmsChosenDays,
    }
}

/// An alarm's time, and its days or that it is off.
fn push_alarm(l: &mut Line, locale: &Locale, alarm: Alarm) -> Result<(), Overflow> {
    locale.time(l, Clock::at(alarm.at))?;
    l.push_verbatim(" ")?;
    locale.message(l, if alarm.on { days_name(alarm.days) } else { Msg::AlarmsOff })
}

/// The alarms, the next to ring white and the rest grey.
#[must_use]
pub fn compose_alarms(rows: &Rows, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    b.at(faces.words, TITLE, |l| locale.message(l, Msg::AlarmsTitle));
    if rows.rows.iter().all(Option::is_none) {
        b.at(faces.id, PICKER_ROW[0], |l| locale.message(l, Msg::AlarmsNone));
        b.at(faces.id, PICKER_HINT, |l| locale.message(l, Msg::AlarmsSelectAdds));
        return (b.glass, b.short);
    }
    for (i, (row, baseline)) in rows.rows.iter().zip(PICKER_ROW).enumerate() {
        let Some(Shown::Alarm(alarm)) = *row else { continue };
        b.at(faces.id, baseline, |l| if rows.marked == Some(i) { push_alarm(l, locale, alarm) } else { l.dimmed(|l| push_alarm(l, locale, alarm)) });
    }
    b.at(faces.id, PICKER_HINT, |l| locale.message(l, Msg::AlarmsSelectSets));
    (b.glass, b.short)
}

fn rings_in(minutes: u32) -> Msg {
    match (minutes / 60, minutes % 60) {
        (0, m) => Msg::AlarmsInMinutes { m },
        (h, m) if h < 24 => Msg::AlarmsInHours { h, m },
        (h, _) => Msg::AlarmsInDays { d: h / 24, h: h % 24 },
    }
}

/// Setting the alarms: the list, an alarm's choices, or its time and days with the field Up and
/// Down change white.
#[must_use]
pub fn compose_alarm_editor(view: &View, locale: &Locale, faces: &Faces) -> (Glass, Short) {
    let mut b = Builder::new();
    match *view {
        View::List(rows, minutes) => {
            b.at(faces.words, TITLE, |l| locale.message(l, Msg::AlarmsTitle));
            for (i, (row, baseline)) in rows.rows.iter().zip(PICKER_ROW).enumerate() {
                let Some(row) = *row else { continue };
                cursor_row(&mut b, faces, baseline, rows.marked == Some(i), |l| match row {
                    Shown::New => locale.message(l, Msg::AlarmsNew),
                    Shown::Alarm(alarm) => push_alarm(l, locale, alarm),
                });
            }
            b.at(faces.id, PICKER_HINT, |l| locale.message(l, minutes.map_or(Msg::PickerSelectChooses, rings_in)));
        }
        View::Chosen(alarm, chosen) => {
            b.at(faces.words, TITLE, |l| locale.time(l, Clock::at(alarm.at)));
            for (choice, baseline) in Choice::ALL.into_iter().zip(PICKER_ROW) {
                let msg = match choice {
                    Choice::Turn if alarm.on => Msg::AlarmsTurnOff,
                    Choice::Turn => Msg::AlarmsTurnOn,
                    Choice::Edit => Msg::AlarmsEdit,
                    Choice::Delete => Msg::AlarmsDelete,
                };
                cursor_row(&mut b, faces, baseline, choice == chosen, |l| locale.message(l, msg));
            }
            b.at(faces.id, PICKER_HINT, |l| locale.message(l, Msg::PickerSelectChooses));
        }
        View::Setting(draft) => {
            b.at(faces.words, TITLE, |l| locale.message(l, if draft.of.is_some() { Msg::AlarmsEditTitle } else { Msg::AlarmsNewTitle }));
            b.at(faces.time, ALARM_TIME, |l| {
                locale.time.iter().try_for_each(|piece| {
                    let set = matches!((piece, draft.field), (TimePiece::Hour, Field::Hour) | (TimePiece::Minute, Field::Minute));
                    if set { piece.write(l, Clock::at(draft.at)) } else { l.dimmed(|l| piece.write(l, Clock::at(draft.at))) }
                })
            });
            b.at(faces.words, ALARM_DAYS, |l| {
                let days = days_name(draft.days);
                if draft.field == Field::Days { locale.message(l, days) } else { l.dimmed(|l| locale.message(l, days)) }
            });
            b.at(faces.id, ALARM_HINT, |l| {
                locale.message(l, match draft.field {
                    Field::Hour | Field::Minute => Msg::AlarmsSelectNext,
                    Field::Days => Msg::AlarmsSelectSaves,
                })
            });
        }
    }
    (b.glass, b.short)
}

/// The row under the cursor black, pointed at in the larger face as far as all of it still fits,
/// the pointer dropped only where that keeps all of it; any other grey.
fn cursor_row(b: &mut Builder, faces: &Faces, baseline: i32, selected: bool, text: impl Fn(&mut Line) -> Result<(), Overflow>) {
    if !selected {
        b.at(faces.id, baseline, |l| l.dimmed(&text));
        return;
    }
    let pointed = |l: &mut Line, pointer: &str| {
        l.push_verbatim(pointer)?;
        text(l)
    };
    for (font, pointer) in [(faces.words, "> "), (faces.id, "> "), (faces.id, ">"), (faces.id, "")] {
        let mut line = Line::new();
        if pointed(&mut line, pointer).is_ok() && crate::glass::text::fits(&font, baseline, &line) {
            return b.at(font, baseline, |l| pointed(l, pointer));
        }
    }
    // Cut however it is drawn: the text rather than the pointer.
    b.at(faces.id, baseline, |l| pointed(l, ">"));
}

/// The chosen sensor's symbol, then its label: cut at the end, never the symbol.
fn chosen_label(l: &mut Line, label: Label) -> Result<(), Overflow> {
    let mut buf = [0u8; 4];
    l.push_verbatim(symbol(Shape::Heart, Mark::Solid).encode_utf8(&mut buf))?;
    l.push_verbatim(" ")?;
    l.push_verbatim(label.as_str())
}

fn push_upper(line: &mut Line, s: &str) -> Result<(), Overflow> {
    for c in s.chars() {
        let mut buf = [0u8; 4];
        line.push_verbatim(c.to_ascii_uppercase().encode_utf8(&mut buf))?;
    }
    Ok(())
}

/// False, drawing nothing, when `fb` is not `WIDTH * HEIGHT` bytes.
pub fn render(fb: &mut [u8], glass: &Glass) -> bool {
    if !backdrop(fb, glass.switch()) {
        return false;
    }
    if let Ground::Plain(colour) = glass.ground() {
        blit::fill(fb, 0..H, 0..W, colour.0);
    }
    for f in glass.fills().iter().flatten() {
        blit::fill(fb, f.rows.0..f.rows.1, f.columns.0..f.columns.1, f.colour.0);
    }
    (0..glass.len()).all(|i| draw_line(fb, glass, i))
}

/// [`background`] with `switch` on it; false for a buffer of the wrong size.
pub fn backdrop(fb: &mut [u8], switch: Option<Switch>) -> bool {
    if !background(fb) {
        return false;
    }
    backdrop_in(fb, switch, 0..H, 0..W);
    true
}

/// [`backdrop`] within `rows` and `columns` only: [`background_in`], then the switch's part there.
pub fn backdrop_in(fb: &mut [u8], switch: Option<Switch>, rows: Range<i32>, columns: Range<i32>) {
    background_in(fb, rows.clone(), columns.clone());
    let Some(switch) = switch else { return };
    let rows = rows.start.max(crate::glass::switch::ROWS.start)..rows.end.min(crate::glass::switch::ROWS.end);
    if rows.is_empty() || columns.is_empty() {
        return;
    }
    let Some(mut surface) = Surface::<Abgr2222>::round(fb, WIDTH, HEIGHT) else { return };
    let area = Rectangle::new(
        Point::new(columns.start, rows.start),
        Size::new(columns.len().try_into().unwrap_or(0), rows.len().try_into().unwrap_or(0)),
    );
    crate::glass::switch::draw(&mut surface.clipped(&area), switch);
}

/// [`background`] within `rows` and `columns` only, so no copy of it need be kept.
pub fn background_in(fb: &mut [u8], rows: Range<i32>, columns: Range<i32>) {
    let (rows, columns) = (rows.start.clamp(0, H)..rows.end.clamp(0, H), columns.start.clamp(0, W)..columns.end.clamp(0, W));
    if fb.len() != (WIDTH * HEIGHT) as usize || columns.is_empty() {
        return;
    }
    #[allow(clippy::cast_sign_loss)]
    let (a, z) = (columns.start as usize, columns.end as usize);
    #[allow(clippy::cast_sign_loss)]
    for y in rows.start as usize..rows.end as usize {
        let row = &mut fb[y * WIDTH as usize..(y + 1) * WIDTH as usize];
        row[a..z].fill(Abgr2222::BLACK.0);
        for &(from, to) in &RING_RUNS[y] {
            let (from, to) = (usize::from(from).max(a), usize::from(to).min(z));
            if from < to {
                row[from..to].fill(RING_COLOR.0);
            }
        }
    }
}

/// False for a buffer of the wrong size.
pub fn background(fb: &mut [u8]) -> bool {
    let Some(mut surface) = Surface::<Abgr2222>::round(fb, WIDTH, HEIGHT) else {
        return false;
    };
    surface.clear(Abgr2222::BLACK);
    ring(&mut surface);
    true
}

/// False for a buffer of the wrong size.
pub fn draw_line(fb: &mut [u8], glass: &Glass, i: usize) -> bool {
    let Some(mut surface) = Surface::<Abgr2222>::round(fb, WIDTH, HEIGHT) else {
        return false;
    };
    glass.draw_line_with(&mut surface, i, Abgr2222::WHITE);
    true
}

/// [`Scene::repaint`] over [`backdrop`]; false for a buffer of the wrong size.
pub fn repaint(fb: &mut [u8], scene: &Scene, before: Option<&Scene>, columns: Range<i32>, switch: Option<Switch>) -> bool {
    if fb.len() != (WIDTH * HEIGHT) as usize {
        return false;
    }
    scene.repaint(fb, |fb, rows, columns| backdrop_in(fb, switch, rows, columns), before, columns);
    true
}

fn push_percent(line: &mut Line, locale: &Locale, pct: Option<u8>) -> Result<(), Overflow> {
    match pct {
        Some(pct) => locale.message(line, Msg::ChargePercent { pct: u32::from(pct) }),
        None => locale.message(line, Msg::ChargeUnset),
    }
}
