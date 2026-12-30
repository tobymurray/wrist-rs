//! The watch face, composed from a [`Status`].

use core::ops::Range;

use incised_text::faces;
use inscribed_disc::{Abgr2222, Surface};

use crate::l10n::Msg;

use wrist_ble::policy::status::PhoneStatus;
use wrist_logic::gnss::State as Gnss;
use wrist_logic::pages::{Kind, Target};
use wrist_logic::picker::{window_start, ROWS};
use wrist_logic::power::ChargeNow;
use wrist_logic::record::Record;
use wrist_logic::workout::{Ended, Loss, Refusal, RowerState};

use crate::glass::peers::Sensor;
use crate::glass::symbols::{Mark, Shape, Symbol};

use crate::glass::scene::Scene;
use crate::glass::scheme::Place;
use crate::glass::sheet::{Look, Sheet};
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
    /// The next alarm is within a day.
    pub alarm: bool,
    /// The alarm missed and not yet seen: its word across the top.
    pub missed: bool,
    /// The Bluetooth page has something to say.
    pub see_bluetooth: bool,
    /// A workout being recorded: Select returns to it.
    pub recording: bool,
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
    /// The strap's symbol.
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

const WORKOUT_SYMBOL: i32 = 52;
const TITLE: i32 = 79;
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
        (Some(pin), strap) => b.at(faces.words, WORKOUT_SYMBOL, |l| beside(l, strap, |l| push_symbol(l, pin))),
        (None, Some(symbol)) => b.at(faces.words, WORKOUT_SYMBOL, |l| push_symbol(l, symbol)),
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

/// False, drawing nothing, when `fb` is not `WIDTH * HEIGHT` bytes.
pub fn render(fb: &mut [u8], glass: &Glass) -> bool {
    if !background(fb) {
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

/// [`Scene::repaint`]; false for a buffer of the wrong size.
pub fn repaint(fb: &mut [u8], scene: &Scene, before: Option<&Scene>, columns: Range<i32>) -> bool {
    if fb.len() != (WIDTH * HEIGHT) as usize {
        return false;
    }
    scene.repaint(fb, background_in, before, columns);
    true
}
