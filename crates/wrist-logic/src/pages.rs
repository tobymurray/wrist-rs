//! Which page is on the glass, and where each press moves it: from the face, Down to the glances,
//! Up to the utilities, Select to the sports.

use crate::app::ScreenId;
use crate::screens::{Arrange, Chosen};
use crate::path::Path;
use crate::tuning::{Change, Scope, Setting, Tuning};
use wrist_ble::policy::goals::Want;
use wrist_ble::policy::phone::{Ask, Slot, MAX_PHONES, NUMERIC_BACKSTOP, NUMERIC_DEADLINE};
use wrist_ble::policy::profile::{CONCEPT2, HEART_RATE};
use wrist_ble::policy::status::PhoneStatus;
use wrist_ble::{BdAddr, PeerAddr, SixDigits};
pub use wrist_workout::record::Kind;

/// A button by what it does: which of the case's buttons means it depends on how the watch is
/// worn ([`crate::wear::WearOrientation`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicalButton {
    Up,
    Down,
    Back,
    Select,
}

impl LogicalButton {
    pub const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Back, Self::Select];

    /// Lower case, as the console takes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Back => "back",
            Self::Select => "select",
        }
    }

    /// Capitalised, for the console's log.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Back => "Back",
            Self::Select => "Select",
        }
    }

    /// `up`, `down`, `back` or `select`, in any case.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name().eq_ignore_ascii_case(word))
    }
}

/// A debounced press, short or long ([`crate::buttons`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub button: LogicalButton,
    pub long: bool,
}

/// The pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// The date, the time and the charge.
    #[default]
    Face,
    Alarms,
    /// The charge and what the watch runs on.
    Battery,
    /// The radio and pairing, each a row, and a pairing's prompt.
    Bluetooth,
    /// The sensor the radio reads, such as a heart-rate strap: its reading or what it is doing.
    Sensor,
    /// A workout: starting one of the sport chosen, or the one being recorded ([`Nav::workout_sport`]).
    Workout,
    /// A list of the things to use or set, the settings last.
    Utilities,
    /// A list of what is set once.
    Settings,
    /// How the watch is worn, and the button that changes it.
    System,
    /// The version and the build ID.
    About,
    /// Choosing a sensor of `Target`'s kind.
    Picker(Target),
    /// Choosing a sport to record.
    SportPicker,
    /// Setting the alarms ([`crate::alarm_editor`]).
    AlarmEditor,
    /// The few choices, and the sensors, for a sport; or the choices of every sport that does not
    /// change them.
    SetUp(Scope),
    /// Every setting of GPS's but whether it is on ([`Setting::GPS`]).
    Advanced(Scope),
    /// Choosing one setting's value.
    Edit(Scope, Setting),
    /// How the watch looks ([`Setting::LOOK`]).
    Display,
    /// A sport's screens, those shown first in their order.
    Screens(Kind),
    /// What can be done with one of them.
    Screen(Kind, ScreenId),
}

/// A row of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Open(Page),
    /// A sport, which opens its workout page.
    Sport(Kind),
    /// GPS's named choice, the next by Select.
    Mode(Scope),
    /// A setting, which opens its editor, or of two choices changes to the other
    /// ([`Setting::switches`]).
    Setting(Scope, Setting),
    /// What this scope changes, given up; Select does nothing while it changes nothing.
    ResetGps(Scope),
    /// One of the choices of the setting being edited, by its place in [`Setting::definition`].
    Choice(Scope, Setting, u8),
    /// The radio, which Select turns on or off.
    Radio,
    /// Pairing, which Select opens or closes.
    Pairing,
    /// One of a sport's screens, which opens what can be done with it.
    Screen(Kind, ScreenId),
    Arrange(Kind, ScreenId, Arrange),
    /// The sport's own screens again; Select does nothing while it has them.
    ResetScreens(Kind),
}

/// What Select does with a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selects {
    Opens(Page),
    /// Changes the row to its next choice.
    Steps(Change),
    Takes(Change),
    Radio,
    Pairing,
    Nothing,
}

impl Item {
    #[must_use]
    pub fn selects(self, tuning: &Tuning) -> Selects {
        match self {
            Self::Open(page) => Selects::Opens(page),
            Self::Sport(_) => Selects::Opens(Page::Workout),
            Self::Screen(kind, id) => Selects::Opens(Page::Screen(kind, id)),
            Self::Setting(scope, s) if s.switches() => Selects::Steps(Change::Set(scope, s, 1 - tuning.choice(scope, s).min(1))),
            Self::Setting(scope, s) => Selects::Opens(Page::Edit(scope, s)),
            Self::Mode(scope) => Selects::Steps(Change::NextMode(scope)),
            Self::Choice(scope, s, at) => Selects::Takes(Change::Set(scope, s, at)),
            Self::ResetGps(scope) => if tuning.differs(scope) { Selects::Takes(Change::UseDefault(scope)) } else { Selects::Nothing },
            Self::Arrange(kind, id, how) => if tuning.screens().can(kind, id, how) { Selects::Takes(Change::Arrange(kind, id, how)) } else { Selects::Nothing },
            Self::ResetScreens(kind) => if tuning.screens().list(kind) == Chosen::NONE { Selects::Nothing } else { Selects::Takes(Change::OwnScreens(kind)) },
            Self::Radio => Selects::Radio,
            Self::Pairing => Selects::Pairing,
        }
    }

    /// The word for it on the console.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Open(page) => page.name(),
            Self::Sport(kind) => kind.word(),
            Self::Mode(_) => Setting::Route.definition().word,
            Self::Setting(_, setting) => setting.definition().word,
            Self::ResetGps(_) | Self::ResetScreens(_) => "reset",
            Self::Choice(_, setting, at) => setting.definition().choice(at).word,
            Self::Radio => "radio",
            Self::Pairing => "pairing",
            Self::Screen(_, id) => crate::workout::screen_word(id),
            Self::Arrange(_, _, how) => how.word(),
        }
    }
}

/// The most rows a list can have: [`Items`] drops any past them.
pub(crate) const MOST_ITEMS: usize = 15;

/// A list's rows as they stand now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Items {
    items: [Item; MOST_ITEMS],
    n: usize,
}

impl Items {
    fn of(items: impl IntoIterator<Item = Item>) -> Self {
        let mut out = Self { items: [Item::Open(Page::Face); MOST_ITEMS], n: 0 };
        for (slot, item) in out.items.iter_mut().zip(items) {
            *slot = item;
            out.n += 1;
        }
        out
    }
}

impl core::ops::Deref for Items {
    type Target = [Item];

    fn deref(&self) -> &[Item] {
        &self.items[..self.n]
    }
}

/// What the picker looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A heart-rate strap.
    HeartRate,
    /// A Concept2 PM5, for indoor rowing.
    Rower,
}

impl Target {
    /// The goals' peripheral slot this target's sensor is wanted in.
    #[must_use]
    pub const fn slot(self) -> usize {
        match self {
            Self::HeartRate => 0,
            Self::Rower => 1,
        }
    }

    /// The core's want for `peer` as this target's sensor.
    #[must_use]
    pub const fn want(self, peer: PeerAddr) -> Want {
        match self {
            Self::HeartRate => Want { profile: &HEART_RATE, peer, priority: 0 },
            Self::Rower => Want { profile: &CONCEPT2, peer, priority: 1 },
        }
    }

    /// Whether the workout `recording` keeps this target's sensor from being changed.
    #[must_use]
    pub fn kept_by(self, recording: Option<Kind>) -> bool {
        match self {
            Self::HeartRate => false,
            Self::Rower => recording.is_some_and(Kind::records_rower),
        }
    }

    /// Whether an advertiser named `name`, advertising these services, is this target's sensor.
    pub fn advertised<'a>(self, name: Option<&[u8]>, mut uuids16: impl Iterator<Item = u16>, uuids128: impl Iterator<Item = &'a [u8; 16]>) -> bool {
        match self {
            Self::HeartRate => uuids16.any(|u| u == wrist_ble::profiles::heart_rate::SERVICE),
            Self::Rower => wrist_ble::profiles::concept2::advertised(name, uuids128.copied()),
        }
    }
}

const MAX_HEART: Page = Page::Edit(Scope::Every, Setting::MaxHeart);

/// Up and Down go round these.
pub const GLANCES: &[Page] = &[Page::Sensor, Page::Alarms, Page::Battery];
const UTILITIES: &[Page] = &[Page::AlarmEditor, Page::Bluetooth, Page::Settings];
const SETTINGS: &[Page] = &[Page::SetUp(Scope::Every), Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), MAX_HEART, Page::Display, Page::System, Page::About];

impl Page {
    /// The pages this lists, if it is a list of pages.
    #[must_use]
    pub const fn listed(self) -> Option<&'static [Self]> {
        match self {
            Self::Utilities => Some(UTILITIES),
            Self::Settings => Some(SETTINGS),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Face => "face",
            Self::Battery => "battery",
            Self::Bluetooth => "bluetooth",
            Self::Sensor => "sensor",
            Self::Workout => "workout",
            Self::Utilities => "utilities",
            Self::Settings => "settings",
            Self::System => "system",
            Self::About => "about",
            Self::Picker(_) => "picker",
            Self::SportPicker => "sports",
            Self::Alarms => "alarms",
            Self::AlarmEditor => "alarm-editor",
            Self::SetUp(_) => "set-up",
            Self::Advanced(_) => "advanced",
            Self::Edit(..) => "edit",
            Self::Display => "display",
            Self::Screens(_) => "screens",
            Self::Screen(..) => "screen",
        }
    }

    /// A workout page: one that starts, laps and stops a recording.
    #[must_use]
    pub const fn records(self) -> bool {
        matches!(self, Self::Workout)
    }
}

/// What a press on a page does beyond moving between pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Turn the radio on, or off.
    ToggleBluetooth,
    /// Open pairing to phones and computers with no bond, or close it.
    TogglePairing,
    /// Answer the comparison of these digits: the phone shows the same, or not.
    Compare(SixDigits, bool),
    /// Open the picker for this target, its scan starting.
    OpenPicker(Target),
    /// The picker's cursor this many rows on.
    Move(i8),
    /// Take the row under the picker's cursor.
    Pick,
    /// Change a setting.
    Tune(Change),
    /// Wear the watch the next way ([`crate::wear::WearOrientation::next`]).
    NextWear,
}

impl Action {
    /// Only a move between pages or rows: a picker opened, or its next row.
    const fn only_moves(self) -> bool {
        matches!(self, Self::OpenPicker(_) | Self::Move(_))
    }
}

/// The action `press` takes on `page` while `pairing`, if any, but for a picker's opening and a
/// list's or an editor's choice ([`Nav::pressed`]).
#[must_use]
pub const fn action(page: Page, press: Press, pairing: Option<Ask>) -> Option<Action> {
    match (page, press.button, press.long, pairing) {
        (Page::Bluetooth, LogicalButton::Select, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, true)),
        (Page::Bluetooth, LogicalButton::Back, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, false)),
        (Page::Bluetooth, LogicalButton::Select, true, None) => Some(Action::TogglePairing),
        (Page::Picker(_), LogicalButton::Up, false, _) => Some(Action::Move(-1)),
        (Page::Picker(_), LogicalButton::Down, false, _) => Some(Action::Move(1)),
        (Page::Picker(_), LogicalButton::Select, false, _) => Some(Action::Pick),
        (Page::System, LogicalButton::Select, false, _) => Some(Action::NextWear),
        _ => None,
    }
}

/// The latest pairing key the watch and a central disagree about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyNotice {
    None,
    /// A central refused for a key the watch no longer has, and how many times in a row.
    OldKey(PeerAddr, u32),
    /// A central that lost its key for the watch and failed to pair again.
    LostBond(PeerAddr),
}

impl KeyNotice {
    pub fn refused(&mut self, address: PeerAddr) {
        let tries = match *self {
            Self::OldKey(a, n) if a == address => n.saturating_add(1),
            _ => 1,
        };
        *self = Self::OldKey(address, tries);
    }

    pub fn lost_bond(&mut self, address: PeerAddr) {
        *self = Self::LostBond(address);
    }

    /// The central at `by` paired anew: ends a lost bond's notice unless the two are known to
    /// differ, and an old key's only if no bond would list its address, else [`Self::bonded`] does.
    pub fn paired(&mut self, by: PeerAddr) {
        let ends = match *self {
            Self::None => false,
            Self::OldKey(address, _) => address.identity().is_none(),
            Self::LostBond(address) => address.identity().zip(by.identity()).is_none_or(|(lost, by)| lost == by),
        };
        if ends {
            self.clear();
        }
    }

    /// The central at `by` used keys it kept, so it had not lost them.
    pub fn returned(&mut self, by: PeerAddr) {
        if matches!(*self, Self::LostBond(address) if address.addr == by.addr) {
            self.clear();
        }
    }

    /// The chip's bonds were read: `bonded` is whether one has these address bytes, of either type
    /// (HARDWARE.md, one bond per six address bytes).
    pub fn bonded(&mut self, bonded: impl FnOnce(BdAddr) -> bool) {
        if matches!(*self, Self::OldKey(address, _) if bonded(address.addr)) {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        *self = Self::None;
    }

    #[must_use]
    pub const fn shown(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// The page a waiting `pairing` holds up, or a workout's `notice` not yet given or seen: none while
/// an alarm rings, so the ring's face is seen and the first press stops it.
#[must_use]
pub const fn held(pairing: Option<Ask>, ringing: bool, notice: bool) -> Option<Page> {
    match (pairing, ringing) {
        (Some(_), false) => Some(Page::Bluetooth),
        (None, false) if notice => Some(Page::Workout),
        _ => None,
    }
}

/// How long a glance stays without a press, the heart rate apart.
pub const GLANCE_MS: u64 = 30_000;
/// How long a list, or a page looked at from one, stays without a press.
pub const LIST_MS: u64 = 60_000;
/// How long a page worked at stays without a press, outlasting a strap search watched from it
/// (`wrist_ble::policy::peripheral::GIVE_UP`).
pub const WORK_MS: u64 = 600_000;
/// How long a page the watch brought up stays once it is not needed, before giving back what it
/// covered.
pub const BROUGHT_MS: u64 = 10_000;
const _: () = assert!(BROUGHT_MS < GLANCE_MS && GLANCE_MS < LIST_MS && LIST_MS < WORK_MS);

impl Page {
    /// How long this page stays without a press while `pairing` waits and a workout is
    /// `recording` or not, `None` for as long as it likes: the face always, the Bluetooth page
    /// through a pairing's digits and a workout page through a recording.
    #[must_use]
    pub const fn wait_ms(self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match (self, pairing) {
            (Self::Face, _) | (Self::Bluetooth, Some(_)) => None,
            (Self::Alarms | Self::Battery, _) => Some(GLANCE_MS),
            (Self::Utilities | Self::Settings | Self::SportPicker | Self::SetUp(_) | Self::Advanced(_) | Self::Edit(..) | Self::Bluetooth | Self::System | Self::About | Self::Display | Self::Screens(_) | Self::Screen(..), _) => Some(LIST_MS),
            (page, _) if page.records() && recording.is_some() => None,
            _ => Some(WORK_MS),
        }
    }
}

/// The phone's pairing, as the core's status has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pairing {
    #[default]
    None,
    /// Under way and asking the wearer nothing: before its question, or after its answer.
    Waiting,
    Asking(Ask),
}

impl Pairing {
    #[must_use]
    pub const fn of(phone: PhoneStatus) -> Self {
        match phone {
            PhoneStatus::Pairing { ask: Some(ask), .. } => Self::Asking(ask),
            PhoneStatus::Pairing { ask: None, .. } => Self::Waiting,
            _ => Self::None,
        }
    }

    /// What the wearer is asked, if anything.
    #[must_use]
    pub const fn ask(self) -> Option<Ask> {
        match self {
            Self::Asking(ask) => Some(ask),
            Self::None | Self::Waiting => None,
        }
    }
}

/// A pairing only so far as it asks.
impl From<Option<Ask>> for Pairing {
    fn from(ask: Option<Ask>) -> Self {
        ask.map_or(Self::None, Self::Asking)
    }
}

/// Each phone's link's pairing, by its slot. The wearer is asked one question at a time, the
/// earliest slot's; a compared pairing is followed to its end on its own link, whatever another
/// does meanwhile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pairings([Pairing; MAX_PHONES]);

impl Pairings {
    pub const NONE: Self = Self([Pairing::None; MAX_PHONES]);

    #[must_use]
    pub fn of(links: [Option<PhoneStatus>; MAX_PHONES]) -> Self {
        Self(links.map(|link| link.map_or(Pairing::None, Pairing::of)))
    }

    /// The question put to the wearer, if any, and whose: the earliest slot's that asks, as the
    /// phones' merged status shows it.
    #[must_use]
    pub fn asked(self) -> Option<(Slot, Ask)> {
        Slot::ALL.into_iter().find_map(|slot| self.at(slot).ask().map(|ask| (slot, ask)))
    }

    /// What the wearer is asked, if anything.
    #[must_use]
    pub fn ask(self) -> Option<Ask> {
        self.asked().map(|(_, ask)| ask)
    }

    const fn at(self, slot: Slot) -> Pairing {
        self.0[slot.index()]
    }
}

/// One link's pairing, in the first slot.
impl From<Pairing> for Pairings {
    fn from(pairing: Pairing) -> Self {
        let mut out = Self::NONE;
        out.0[0] = pairing;
        out
    }
}

impl From<Option<Ask>> for Pairings {
    fn from(ask: Option<Ask>) -> Self {
        Pairing::from(ask).into()
    }
}

/// How long after a compared pairing ends the Bluetooth page's rows are still withheld: a press
/// meant for the pairing may still be on the way.
pub const SETTLE_MS: u64 = 2_000;

/// The longest a pairing whose comparison has gone is waited for: the core gives no step of one
/// longer, so past it the core's word is stale and the rows come back.
pub const FINISH_MS: u64 = NUMERIC_DEADLINE.0 as u64 + NUMERIC_BACKSTOP.0 as u64;

/// The Bluetooth page's rows.
pub const BLUETOOTH_ROWS: [Item; 2] = [Item::Radio, Item::Pairing];

/// What the Bluetooth page has up ([`Nav::bluetooth`]): its rows only while Select does what they
/// say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnBluetooth {
    /// A pairing's question.
    Asks(Ask),
    /// How a pairing stands.
    Withheld(Withheld),
    /// [`BLUETOOTH_ROWS`], and which is marked.
    Rows(usize),
}

/// Why the Bluetooth page's rows are withheld ([`Nav::withheld`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withheld {
    /// A compared pairing is still under way: the other device has yet to finish it.
    Finishing,
    /// It ended less than [`SETTLE_MS`] ago.
    Over,
}

/// How long a page that came up by itself is up before a press can be meant for it: the second of
/// two quick presses that stop an alarm is not.
pub const SEEN_MS: u64 = 500;

/// How long a comparison's digits are on the glass before a Select made then is their yes: it
/// covers a press already on its way when they appeared, however long it is held.
pub const READ_MS: u64 = SEEN_MS;

/// A pairing's comparison, as the pages last saw it, and the slot of the link it pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comparison {
    None,
    /// These digits, drawn on its page since then in the image's milliseconds.
    Asking(Slot, SixDigits, u64),
    /// Its question gone and its pairing still under way, since then.
    Answered(Slot, u64),
    /// Its pairing over since then, in the image's milliseconds.
    Gone(u64),
}

/// What takes a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taker {
    /// Nobody: the page has changed since the button went down, so it was meant for another.
    Nobody,
    /// [`Nav::pressed`].
    Pages,
    /// The picker, whose Back is its own only while it shows more than its list.
    PickerBack,
    /// [`crate::alarm_editor`].
    AlarmEditor,
    /// [`crate::workout`].
    Workout,
}

impl Taker {
    /// Who takes `press` with `page` up. A held Back is the pages' from anywhere.
    const fn of(page: Page, press: Press) -> Self {
        match (page, press.button, press.long) {
            (_, LogicalButton::Back, true) => Self::Pages,
            (Page::Picker(_), LogicalButton::Back, false) => Self::PickerBack,
            (Page::AlarmEditor, ..) => Self::AlarmEditor,
            (Page::Workout, ..) => Self::Workout,
            _ => Self::Pages,
        }
    }
}

/// Where a press lands ([`Nav::arrive`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    /// The page whose wait had passed, left first.
    pub left: Option<Page>,
    /// The page up.
    pub up: Page,
    pub taker: Taker,
}

/// What a press came to ([`Nav::pressed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pressed {
    /// The page or a list's cursor changed.
    pub moved: bool,
    /// The page it opened: not one it went back to.
    pub opened: Option<Page>,
    pub action: Option<Action>,
}

/// A page and, if it is a list, the row marked in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    page: Page,
    row: Option<Item>,
}

impl Step {
    const FACE: Self = Self { page: Page::Face, row: None };
}

/// `page` is still there to go back to while `recording` that kind, if any.
fn stays(page: Page, recording: Option<Kind>) -> bool {
    page != Page::SportPicker || recording.is_none()
}

/// Who the page up is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// The wearer, who went to it.
    Wearer,
    /// The watch ([`Nav::show`]), which gives back the page it covered; whether a press has come
    /// since.
    Watch { pressed: bool },
    /// An alarm's ring ([`Nav::ring`]), which does too.
    Ring,
}

/// Where the wearer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nav {
    up: Step,
    /// What it was opened from, the face at the bottom left out.
    path: Path<Step>,
    /// The settings as they are kept ([`Nav::tuned`]).
    tuning: Tuning,
    /// The watch has the GPS receiver.
    gps: bool,
    /// When the page last changed other than by a press ([`Nav::meant`]).
    changed_ms: Option<u64>,
    /// When the Bluetooth page's switch last came back ([`Nav::settled`]).
    switch_ms: Option<u64>,
    /// When the page's wait began, in the image's milliseconds: at a press, or as the watch
    /// changed the page.
    pressed_at_ms: u64,
    /// One was being recorded at the last [`Nav::tick`].
    recorded: bool,
    sport: Kind,
    /// A pairing key wants seeing to ([`Nav::key_trouble`]).
    key_trouble: bool,
    comparison: Comparison,
    over: Over,
}

impl Default for Nav {
    fn default() -> Self {
        Self::new()
    }
}

impl Nav {
    /// On the face.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            up: Step::FACE,
            path: Path::new(),
            tuning: Tuning::SUPPLIED,
            gps: false,
            changed_ms: None,
            switch_ms: None,
            pressed_at_ms: 0,
            recorded: false,
            sport: Kind::ALL[0],
            key_trouble: false,
            comparison: Comparison::None,
            over: Over::Wearer,
        }
    }

    /// The face over whatever is up at `now_ms`, for an alarm's ring, until [`Nav::ring_over`]. A compared
    /// pairing is still remembered: the ring does not bring the rows back early. Its digits are
    /// off the glass, to be read anew if they are drawn again.
    pub fn ring(&mut self, now_ms: u64) {
        self.unread();
        if self.over != Over::Ring {
            self.cover();
            self.up = Step::FACE;
            self.over = Over::Ring;
            self.changed(now_ms);
        }
    }

    /// The face at `now_ms` in place of whatever is up, for the console's profile, with nothing to
    /// give back.
    pub fn to_face(&mut self, now_ms: u64) {
        self.unread();
        self.home();
        self.changed(now_ms);
    }

    /// A comparison's digits are off the glass, to be read anew if they are drawn again.
    fn unread(&mut self) {
        if let Comparison::Asking(slot, _, since) = self.comparison {
            self.comparison = Comparison::Answered(slot, since);
        }
    }

    /// The ring over: what it covered is up again as if pressed to at `now_ms`, unless another page
    /// has come up over the ring's since. True if it is.
    pub fn ring_over(&mut self, now_ms: u64) -> bool {
        if self.over != Over::Ring {
            return false;
        }
        self.over = Over::Wearer;
        self.pressed_at_ms = now_ms;
        self.up = self.path.pop().unwrap_or(Step::FACE);
        self.changed(now_ms);
        true
    }

    /// The page up goes on the way back, unless it does not outlast being covered: a picker's
    /// scan stops, and a page the watch brought up is brought again if it is still wanted.
    fn cover(&mut self) {
        if !self.brought() && !matches!(self.up.page, Page::Face | Page::Picker(_)) {
            self.path.push(self.up);
        }
    }

    /// The watch brought the page up ([`Nav::show`]).
    const fn brought(&self) -> bool {
        matches!(self.over, Over::Watch { .. })
    }

    /// A press at `now_ms`, whatever it does.
    fn touched(&mut self, now_ms: u64) {
        self.pressed_at_ms = now_ms;
        if let Over::Watch { pressed } = &mut self.over {
            *pressed = true;
        }
    }

    #[must_use]
    pub const fn page(&self) -> Page {
        self.up.page
    }

    /// A button held since `down_ms` may scroll: the page up is still the one it was meant for, with
    /// no alarm `ringing` nor the screen of a watch `restarting` over it.
    #[must_use]
    pub const fn scrolls(&self, down_ms: u64, ringing: bool, restarting: bool) -> bool {
        self.meant(down_ms) && !ringing && !restarting
    }

    /// A button that went down at `down_ms` was meant for the page up: but by presses, it has not
    /// changed since, nor so shortly before that the wearer cannot have seen it ([`SEEN_MS`]).
    #[must_use]
    pub const fn meant(&self, down_ms: u64) -> bool {
        match self.changed_ms {
            Some(at) => down_ms >= at.saturating_add(SEEN_MS),
            None => true,
        }
    }

    /// The page changed at `at_ms` by itself.
    fn changed(&mut self, at_ms: u64) {
        self.changed_ms = self.changed_ms.max(Some(at_ms));
    }

    /// Its place among the glances and how many there are, while one is up.
    #[must_use]
    pub fn glance_at(&self) -> Option<(usize, usize)> {
        Some((GLANCES.iter().position(|&g| g == self.up.page)?, GLANCES.len()))
    }

    /// The settings were changed, or read at boot; a watch without the `gps` receiver offers none
    /// of the receiver's. If the marked row goes, the mark moves to the row now in its
    /// place, or to the last.
    pub fn tuned(&mut self, tuning: Tuning, gps: bool) {
        let marked = self.rows().map(|(_, at)| at);
        (self.tuning, self.gps) = (tuning, gps);
        if let Some((at, rows)) = marked.zip(self.items(self.up.page)) {
            if !rows.iter().any(|&row| Some(row) == self.up.row) {
                self.up.row = Some(rows[at.min(rows.len() - 1)]);
            }
        }
    }

    /// Whether the watch and a phone or computer disagree about a pairing key: the Bluetooth page
    /// then opens on pairing, which mends it, and not on turning the radio off.
    pub const fn key_trouble(&mut self, trouble: bool) {
        self.key_trouble = trouble;
    }

    /// `tuning` with the choice the editor up is on, so that how the watch would look is seen
    /// before it is taken.
    #[must_use]
    pub fn trying(&self, mut tuning: Tuning) -> Tuning {
        if let Some(Item::Choice(scope, setting, at)) = self.up.row {
            tuning.apply(Change::Set(scope, setting, at));
        }
        tuning
    }

    /// The rows of `page`, if it is a list and has any.
    fn items(&self, page: Page) -> Option<Items> {
        // GPS's settings, where they are offered for `scope`.
        let tunes = |scope: Scope| (self.gps && scope.takes(Setting::Route)).then_some(self.tuning);
        let items = match page {
            Page::SportPicker => Items::of(Kind::ALL.map(Item::Sport)),
            Page::SetUp(scope) => {
                let sport = if let Scope::Sport(kind) = scope { Some(kind) } else { None };
                let offered = tunes(scope).is_some();
                let sensor = |target| Item::Open(Page::Picker(target));
                Items::of(
                    offered.then_some(Item::Mode(scope)).into_iter()
                        .chain(sport.filter(|k| k.records_rower()).map(|_| sensor(Target::Rower)))
                        .chain(sport.map(|_| sensor(Target::HeartRate)))
                        .chain((offered && sport.is_some() && scope.takes(Setting::AutoLap)).then_some(Item::Setting(scope, Setting::AutoLap)))
                        .chain(sport.map(|kind| Item::Open(Page::Screens(kind))))
                        .chain(offered.then_some(Item::Open(Page::Advanced(scope)))),
                )
            }
            Page::Edit(scope, setting) => Items::of((0..).zip(setting.definition().choices).map(|(at, _)| Item::Choice(scope, setting, at))),
            // GPS itself is turned on and off by the set-up's own row.
            Page::Advanced(scope) => {
                let settings = Setting::GPS.into_iter().filter(|&s| s != Setting::Route).map(move |s| Item::Setting(scope, s));
                Items::of(tunes(scope).into_iter().flat_map(|_| settings.clone().chain([Item::ResetGps(scope)])))
            }
            Page::Bluetooth => Items::of(BLUETOOTH_ROWS),
            Page::Display => Items::of(Setting::LOOK.map(|s| Item::Setting(Scope::Every, s))),
            Page::Screens(kind) => {
                let screens = self.tuning.screens();
                let all = screens.shown(kind).iter().copied().chain(screens.hidden(kind)).map(|id| Item::Screen(kind, id));
                Items::of(all.chain([Item::ResetScreens(kind)]))
            }
            Page::Screen(kind, id) => Items::of(self.tuning.screens().offers(kind, id).map(|how| Item::Arrange(kind, id, how))),
            _ => {
                let pages = page.listed()?.iter().copied();
                Items::of(pages.filter(|&p| self.gps || p != Page::SetUp(Scope::Every)).map(Item::Open))
            }
        };
        (!items.is_empty()).then_some(items)
    }

    /// The rows of the list up and which is marked; `None` on a page that is not a list, or has
    /// nothing to list.
    #[must_use]
    pub fn rows(&self) -> Option<(Items, usize)> {
        let rows = self.items(self.up.page)?;
        let at = rows.iter().position(|&row| Some(row) == self.up.row).unwrap_or(0);
        Some((rows, at))
    }

    /// The sport picker's cursor: the sport its Select opens the workout page for.
    #[must_use]
    pub const fn sport(&self) -> Kind {
        self.sport
    }

    /// The sport the workout page is for while `recording` that kind, if any: the recording's,
    /// else the one the picker chose.
    #[must_use]
    pub const fn workout_sport(&self, recording: Option<Kind>) -> Kind {
        match recording {
            Some(kind) => kind,
            None => self.sport,
        }
    }

    /// The row `page` opens at: a list's first, the sports' last chosen, Bluetooth's pairing while a
    /// key is in trouble and an editor's choice kept.
    fn opens_at(&self, page: Page) -> Option<Item> {
        match page {
            Page::SportPicker => Some(Item::Sport(self.sport)),
            Page::Bluetooth if self.key_trouble => Some(Item::Pairing),
            Page::Edit(scope, setting) => Some(Item::Choice(scope, setting, self.tuning.choice(scope, setting))),
            _ => self.items(page).and_then(|rows| rows.first().copied()),
        }
    }

    /// `page` over the one up, which Back returns to. Returns `page`.
    fn open(&mut self, page: Page) -> Page {
        if self.up.page != Page::Face {
            self.path.push(self.up);
        }
        self.up = Step { page, row: self.opens_at(page) };
        self.over = Over::Wearer;
        page
    }

    /// The page Back goes to while `recording` that kind, if any; `None` for the face. The sports
    /// are stepped over then: the recording's page would take their place.
    #[must_use]
    pub fn under(&self, recording: Option<Kind>) -> Option<Page> {
        self.path.latest_first().map(|step| step.page).find(|&under| stays(under, recording))
    }

    /// `page` is up, or is given back once what covers it goes.
    #[must_use]
    pub fn holds(&self, page: Page) -> bool {
        self.up.page == page || self.path.latest_first().any(|step| step.page == page)
    }

    /// One step back at `now_ms`, to the page [`Nav::under`] gives.
    pub fn back(&mut self, now_ms: u64, recording: Option<Kind>) {
        self.pressed_at_ms = now_ms;
        self.over = Over::Wearer;
        self.up = loop {
            match self.path.pop() {
                Some(step) if !stays(step.page, recording) => {}
                step => break step.unwrap_or(Step::FACE),
            }
        };
    }

    fn home(&mut self) {
        self.up = Step::FACE;
        self.path = Path::new();
        self.over = Over::Wearer;
    }

    /// Move for `press` while `recording` that kind, if any: the page it opened, if it did.
    fn go(&mut self, press: Press, now_ms: u64, recording: Option<Kind>) -> Option<Page> {
        use LogicalButton::{Back, Down, Select, Up};
        let by = |len: usize| if press.button == Down { 1 } else { len - 1 };
        match (self.up.page, press.button, press.long) {
            (_, Back, true) => self.home(),
            (Page::Face, Select, true) => return Some(self.open(Page::Workout)),
            (_, _, true) | (Page::Face, Back, _) => {}
            (Page::Face, Down, _) => return Some(self.open(GLANCES[0])),
            (Page::Face, Up, _) => return Some(self.open(Page::Utilities)),
            (Page::Face, Select, _) => return Some(self.open(if recording.is_some() { Page::Workout } else { Page::SportPicker })),
            (_, Back, _) | (Page::Edit(..), Select, _) => self.back(now_ms, recording),
            // Another row takes the place of these, and a second press would be its.
            (_, Select, _) if matches!(self.up.row, Some(Item::Arrange(_, _, Arrange::Show | Arrange::Hide))) => self.back(now_ms, recording),
            // Its own page gives this one only from its set-up row.
            (Page::Workout, Select, _) if recording.is_none() => return Some(self.open(Page::SetUp(Scope::Sport(self.sport)))),
            (Page::Alarms, Select, _) => return Some(self.open(Page::AlarmEditor)),
            (Page::Sensor, Select, _) => return Some(self.open(Page::Picker(Target::HeartRate))),
            (page, Up | Down, _) => {
                if let Some((rows, at)) = self.rows() {
                    let row = rows[(at + by(rows.len())) % rows.len()];
                    self.up.row = Some(row);
                    if let Item::Sport(sport) = row {
                        self.sport = sport;
                    }
                } else if let Some(at) = GLANCES.iter().position(|&g| g == page) {
                self.up.page = GLANCES[(at + by(GLANCES.len())) % GLANCES.len()];
                }
            }
            (_, Select, _) => {
                return match self.selects() {
                    Some(Selects::Opens(page)) => Some(self.open(page)),
                    _ => None,
                };
            }
        }
        None
    }

    /// Where `press`, whose button went down at `down_ms`, lands at `now_ms`, while `pairings` wait
    /// and a workout is `recording` or not: a page whose wait has passed is left first, so that a
    /// press since goes to the one it leaves for. [`Taker::Pages`] then gives it to [`Nav::pressed`].
    pub fn arrive(&mut self, press: Press, down_ms: u64, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>) -> Arrival {
        let pairings = pairings.into();
        self.gone(now_ms, pairings);
        let left = self.time_out(now_ms, pairings.ask(), recording);
        self.settled(now_ms);
        let up = self.up.page;
        let before_switch = up == Page::Bluetooth
            && press.button != LogicalButton::Back
            && self.switch_ms.is_some_and(|at| down_ms < at.saturating_add(SEEN_MS));
        if self.meant(down_ms) && !before_switch {
            return Arrival { left, up, taker: Taker::of(up, press) };
        }
        self.touched(now_ms);
        Arrival { left, up, taker: Taker::Nobody }
    }

    /// Apply `press`, made at `made_ms` and [arrived](Nav::arrive) at `now_ms`, while `pairings` wait
    /// and a workout is `recording` or not. A held Back is the face from anywhere but a pairing's
    /// question. A comparison takes a yes only from a press made once its digits had been on the
    /// glass for [`READ_MS`], however long it was then held, and one whose pairing is not yet
    /// over and settled leaves the radio and the pairing window alone ([`Nav::withheld`]).
    pub fn pressed(&mut self, press: Press, made_ms: u64, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>) -> Pressed {
        let pairings = pairings.into();
        self.gone(now_ms, pairings);
        let pairing = pairings.ask();
        let before = self.up;
        let covered = self.up.page == Page::Bluetooth && !matches!(self.bluetooth(now_ms, pairings), OnBluetooth::Rows(_));
        let action = match action(self.up.page, press, pairing).or_else(|| if covered { None } else { self.chooses(press) }) {
            // A held Select may still be meant for the digits.
            Some(Action::TogglePairing) if covered => None,
            Some(Action::Compare(digits, true)) if !self.read(digits, made_ms) => None,
            action => action,
        };
        self.touched(now_ms);
        let stays = press.long && pairing.is_some() || matches!(press.button, LogicalButton::Up | LogicalButton::Down);
        let opened = if covered && stays { None } else { self.go(press, now_ms, recording) };
        let action = match opened {
            Some(Page::Picker(target)) => Some(Action::OpenPicker(target)),
            _ => action,
        };
        Pressed { moved: self.up != before, opened, action }
    }

    /// Whether a short press of `button` going down now would only move, and its hold do nothing
    /// that is lost by giving it at once ([`crate::buttons::Buttons::sample`]). `own` answers for a
    /// page that takes its own presses, `None` leaving it to the pages.
    #[must_use]
    pub fn at_once(mut self, button: LogicalButton, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>, own: impl FnOnce(Taker) -> Option<bool>) -> bool {
        let pairings = pairings.into();
        if pairings.ask().is_some() {
            return false;
        }
        let own = match self.arrive(Press { button, long: false }, now_ms, now_ms, pairings, recording).taker {
            Taker::Nobody => Some(false),
            Taker::Pages | Taker::PickerBack => None,
            taker => own(taker),
        };
        own.unwrap_or_else(|| {
            let tried = |long| {
                let mut nav = self;
                let pressed = nav.pressed(Press { button, long }, now_ms, now_ms, pairings, recording);
                (nav, pressed)
            };
            let (short, held) = (tried(false), tried(true));
            short.1.action.is_none_or(Action::only_moves)
                && (button == LogicalButton::Back || held == short || (held.1.action.is_none() && !held.1.moved))
        })
    }

    /// What `press` does to the row marked, or the editor's choice it keeps.
    fn chooses(&self, press: Press) -> Option<Action> {
        if press.long || press.button != LogicalButton::Select {
            return None;
        }
        match self.selects()? {
            Selects::Opens(_) | Selects::Nothing => None,
            Selects::Steps(change) | Selects::Takes(change) => Some(Action::Tune(change)),
            Selects::Radio => Some(Action::ToggleBluetooth),
            Selects::Pairing => Some(Action::TogglePairing),
        }
    }

    /// What Select does with the row marked, on a page of them.
    fn selects(&self) -> Option<Selects> {
        self.rows().map(|(rows, at)| rows[at].selects(&self.tuning))
    }

    /// The watch brings `page` up over whatever is, at `now_ms`; true when the page
    /// changed. A ring still up is over.
    pub fn show(&mut self, page: Page, now_ms: u64) -> bool {
        let rung = self.ring_over(now_ms);
        self.pressed_at_ms = now_ms;
        if self.up.page == page {
            return rung;
        }
        self.cover();
        self.up = Step { page, row: self.opens_at(page) };
        self.over = Over::Watch { pressed: false };
        self.changed(now_ms);
        true
    }

    /// The wearer went to `page` at `now_ms` by a press the page up took itself: its wait starts
    /// again, and Back returns to the one it was opened from.
    pub fn take(&mut self, page: Page, now_ms: u64) {
        self.touched(now_ms);
        if self.up.page != page {
            self.open(page);
        }
    }

    /// A sensor of `target`'s kind was chosen in its picker at `now_ms`: back to where the picker
    /// was opened, and for a strap on to its reading.
    pub fn picked(&mut self, target: Target, now_ms: u64) {
        self.back(now_ms, None);
        if target == Target::HeartRate && self.up.page != Page::Sensor {
            self.open(Page::Sensor);
        }
    }

    /// Whether `pairings` ask a comparison, which link's, which digits and since when, noted at
    /// `now_ms` by the pass that draws them ([`Nav::tick`]).
    fn see(&mut self, now_ms: u64, pairings: Pairings) {
        self.gone(now_ms, pairings);
        match (pairings.asked(), self.comparison) {
            // Its digits are on the glass only once its page is up.
            (Some((_, Ask::Compare(_))), _) if !matches!(self.up.page, Page::Bluetooth) => {}
            (Some((slot, Ask::Compare(digits))), Comparison::Asking(at, asked, _)) if (slot, digits) == (at, asked) => {}
            (Some((slot, Ask::Compare(digits))), _) => {
                self.comparison = Comparison::Asking(slot, digits, now_ms);
                self.changed(now_ms);
            }
            _ => {}
        }
    }

    /// The comparison no longer asked, noted at `now_ms`: its link's pairing in `pairings` still
    /// under way, or over. Nothing while that link asks a comparison, which [`Nav::see`] reads.
    fn gone(&mut self, now_ms: u64, pairings: Pairings) {
        let over = match self.comparison {
            Comparison::Asking(slot, ..) | Comparison::Answered(slot, _) => match (self.comparison, pairings.at(slot)) {
                (_, Pairing::Asking(Ask::Compare(_))) => false,
                (_, Pairing::None) => true,
                (Comparison::Answered(_, since), _) => now_ms >= since.saturating_add(FINISH_MS),
                _ => {
                    self.comparison = Comparison::Answered(slot, now_ms);
                    false
                }
            },
            Comparison::None | Comparison::Gone(_) => false,
        };
        if over {
            // It held the page, however long since the last press: the wait starts now.
            if matches!(self.up.page, Page::Bluetooth) {
                self.pressed_at_ms = now_ms;
            }
            self.comparison = Comparison::Gone(now_ms);
        }
    }

    /// What the Bluetooth page has up at `now_ms`, while `pairings` wait.
    #[must_use]
    pub fn bluetooth(&self, now_ms: u64, pairings: impl Into<Pairings>) -> OnBluetooth {
        match (pairings.into().ask(), self.withheld(now_ms)) {
            (Some(ask), _) => OnBluetooth::Asks(ask),
            (None, Some(why)) => OnBluetooth::Withheld(why),
            (None, None) => OnBluetooth::Rows(self.rows().map_or(0, |(_, at)| at)),
        }
    }

    /// Why the Bluetooth page's rows are out of reach at `now_ms`, if they are.
    #[must_use]
    pub const fn withheld(&self, now_ms: u64) -> Option<Withheld> {
        match self.comparison {
            Comparison::Answered(..) => Some(Withheld::Finishing),
            Comparison::Gone(_) if self.settling(now_ms) => Some(Withheld::Over),
            _ => None,
        }
    }

    /// A comparison's digits are on the glass: the light stays on for as long.
    #[must_use]
    pub const fn comparing(&self) -> bool {
        matches!(self.comparison, Comparison::Asking(..))
    }

    /// `digits` had been on the glass for [`READ_MS`] at `made_ms`.
    fn read(&self, digits: SixDigits, made_ms: u64) -> bool {
        matches!(self.comparison, Comparison::Asking(_, asked, since) if asked == digits && made_ms >= since.saturating_add(READ_MS))
    }

    /// A compared pairing ended less than [`SETTLE_MS`] before `now_ms`.
    #[must_use]
    const fn settling(&self, now_ms: u64) -> bool {
        matches!(self.comparison, Comparison::Gone(at) if now_ms < at.saturating_add(SETTLE_MS))
    }

    /// A compared pairing's end forgotten once it has settled, after the page it brought up has left
    /// by it. On the Bluetooth page that brings the rows back, which a button already
    /// down was not meant for, but Back.
    fn settled(&mut self, now_ms: u64) {
        if let Comparison::Gone(at) = self.comparison {
            if !self.settling(now_ms) {
                self.comparison = Comparison::None;
                if self.up.page == Page::Bluetooth {
                    self.switch_ms = Some(at.saturating_add(SETTLE_MS));
                    if self.key_trouble {
                        self.up.row = Some(Item::Pairing);
                    }
                }
            }
        }
    }

    /// When the page's wait ends while `pairing` waits and a workout is `recording` or not:
    /// `None` while the page stays ([`Page::wait_ms`]).
    const fn wait_ends_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match (self.up.page.wait_ms(pairing, recording), self.up.page, self.comparison) {
            // What a recording just ended came to is only now there to see: its wait starts at
            // the next tick.
            (Some(_), Page::Workout, _) if self.recorded => None,
            // The page stays for the end of a pairing whose comparison was on it.
            (_, Page::Bluetooth, Comparison::Answered(..)) | (None, ..) => None,
            // Nobody pressed at the comparison that brought the page up: it goes as its rows
            // would come back, live to a press in the dark.
            (Some(_), Page::Bluetooth, Comparison::Gone(at)) if matches!(self.over, Over::Watch { pressed: false }) => Some(at.saturating_add(SETTLE_MS)),
            (Some(_), ..) if self.brought() => Some(self.pressed_at_ms.saturating_add(BROUGHT_MS)),
            (Some(wait), ..) => Some(self.pressed_at_ms.saturating_add(wait)),
        }
    }

    /// When [`Nav::tick`] next has something to do, or the Bluetooth page its rows to draw
    /// again, while `pairing` waits and a workout is `recording` or not.
    #[must_use]
    pub fn deadline_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        let rows = match (self.up.page, self.comparison) {
            (Page::Bluetooth, Comparison::Gone(at)) => Some(at.saturating_add(SETTLE_MS)),
            (Page::Bluetooth, Comparison::Answered(_, since)) => Some(since.saturating_add(FINISH_MS)),
            _ => None,
        };
        self.wait_ends_ms(pairing, recording).into_iter().chain(rows).min()
    }

    /// The page up at `now_ms`: once this page's wait has passed, the face, or what the watch
    /// brought it up over.
    #[must_use]
    pub fn at(&self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Page {
        match self.wait_ends_ms(pairing, recording) {
            Some(due) if now_ms >= due => self.under(recording).filter(|_| self.brought()).unwrap_or(Page::Face),
            _ => self.up.page,
        }
    }

    /// Leaves the page once its wait has passed, for the page [`Nav::at`] gives: the one left, if
    /// it was.
    fn time_out(&mut self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Option<Page> {
        let (left, due) = (self.up.page, self.wait_ends_ms(pairing, recording)?);
        if self.at(now_ms, pairing, recording) == left {
            return None;
        }
        if self.brought() {
            self.back(now_ms, recording);
        } else {
            self.home();
        }
        self.changed(due);
        Some(left)
    }

    /// Off the page once its wait has passed, or from the sport picker to the workout
    /// page once `recording`: the page left, if it was.
    pub fn tick(&mut self, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>) -> Option<Page> {
        let pairings = pairings.into();
        self.see(now_ms, pairings);
        let pairing = pairings.ask();
        if core::mem::replace(&mut self.recorded, recording.is_some()) && recording.is_none() && self.up.page == Page::Workout {
            self.pressed_at_ms = now_ms;
        }
        if self.up.page == Page::SportPicker && recording.is_some() {
            self.pressed_at_ms = now_ms;
            self.up = Step { page: Page::Workout, row: None };
            self.changed(now_ms);
            return Some(Page::SportPicker);
        }
        let left = self.time_out(now_ms, pairing, recording);
        self.settled(now_ms);
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::Mode;
    use wrist_ble::AddrKind;

    const DIGITS: SixDigits = SixDigits::from_low_digits(1);
    const COMPARE: Ask = Ask::Compare(DIGITS);
    const PASSKEY: Ask = Ask::Passkey(DIGITS);

    fn central(kind: AddrKind, top: u8) -> PeerAddr {
        PeerAddr { kind, addr: BdAddr::new([1, 2, 3, 4, 5, top]) }
    }

    const fn short(button: LogicalButton) -> Press {
        Press { button, long: false }
    }

    const fn long(button: LogicalButton) -> Press {
        Press { button, long: true }
    }

    #[test]
    fn an_old_key_is_counted_per_central_until_the_radio_is_off() {
        let (a, b) = (central(AddrKind::PUBLIC, 1), central(AddrKind::PUBLIC, 2));
        let mut key = KeyNotice::None;
        assert!(!key.shown());
        key.refused(a);
        key.refused(a);
        assert_eq!(key, KeyNotice::OldKey(a, 2));
        key.refused(b);
        assert_eq!(key, KeyNotice::OldKey(b, 1));
        key.clear();
        assert!(!key.shown());
    }

    #[test]
    fn an_old_key_is_noticed_until_its_central_is_bonded() {
        for kind in [AddrKind::PUBLIC, AddrKind::RANDOM] {
            let (a, b) = (central(kind, 0xC0), central(kind, 0xC1));
            let mut key = KeyNotice::None;
            key.refused(a);
            key.paired(b);
            key.bonded(|addr| addr == b.addr);
            assert_eq!(key, KeyNotice::OldKey(a, 1), "another central paired");
            key.bonded(|addr| addr == a.addr);
            assert_eq!(key, KeyNotice::None);
        }
    }

    #[test]
    fn an_old_key_from_a_private_address_is_noticed_until_a_pairing() {
        for top in [0x00, 0x3F, 0x40, 0x7F, 0x80, 0xBF] {
            let mut key = KeyNotice::None;
            key.refused(central(AddrKind::RANDOM, top));
            key.bonded(|_| false);
            assert!(key.shown(), "{top:#x}");
            key.paired(central(AddrKind::PUBLIC, 1));
            assert!(!key.shown(), "{top:#x}");
        }
        let mut key = KeyNotice::None;
        key.refused(central(AddrKind::PUBLIC, 0x40));
        key.paired(central(AddrKind::PUBLIC, 1));
        assert!(key.shown(), "a public address");
    }

    #[test]
    fn an_old_key_on_a_link_never_seen_to_connect_is_noticed_until_a_pairing() {
        let mut key = KeyNotice::None;
        key.refused(PeerAddr { kind: AddrKind::PUBLIC, addr: BdAddr::new([0; 6]) });
        key.bonded(|_| false);
        assert!(key.shown());
        key.paired(central(AddrKind::PUBLIC, 1));
        assert!(!key.shown());
    }

    #[test]
    fn a_lost_bond_is_noticed_until_its_central_may_have_paired() {
        let (a, private) = (central(AddrKind::PUBLIC, 1), central(AddrKind::RANDOM, 0x40));
        let mut key = KeyNotice::None;
        key.lost_bond(a);
        key.bonded(|_| true);
        assert_eq!(key, KeyNotice::LostBond(a), "a bonded central's return reads the bonds too");
        key.paired(central(AddrKind::PUBLIC, 2));
        assert_eq!(key, KeyNotice::LostBond(a), "another central paired");
        for (lost, by) in [(a, a), (a, private), (private, a)] {
            key.lost_bond(lost);
            key.paired(by);
            assert_eq!(key, KeyNotice::None, "{lost:?} {by:?}");
        }
    }

    #[test]
    fn a_lost_bond_is_noticed_until_its_central_returns_with_its_keys() {
        let (a, private) = (central(AddrKind::PUBLIC, 1), central(AddrKind::RANDOM, 0x40));
        let mut key = KeyNotice::None;
        for (lost, by) in [(a, central(AddrKind::PUBLIC, 2)), (a, private), (private, a)] {
            key.lost_bond(lost);
            key.returned(by);
            assert_eq!(key, KeyNotice::LostBond(lost), "{by:?}");
        }
        for lost in [a, private] {
            key.lost_bond(lost);
            key.returned(lost);
            assert_eq!(key, KeyNotice::None);
        }
        key.refused(a);
        key.returned(a);
        assert_eq!(key, KeyNotice::OldKey(a, 1));
    }

    #[test]
    fn the_latest_key_notice_replaces_the_one_before() {
        let a = central(AddrKind::PUBLIC, 1);
        let mut key = KeyNotice::None;
        key.lost_bond(a);
        assert!(key.shown());
        key.refused(a);
        assert_eq!(key, KeyNotice::OldKey(a, 1));
        key.lost_bond(a);
        assert_eq!(key, KeyNotice::LostBond(a));
        key.refused(a);
        assert_eq!(key, KeyNotice::OldKey(a, 1), "counted afresh after another notice");
    }

    #[test]
    fn buttons_round_trip_by_name() {
        for b in LogicalButton::ALL {
            assert_eq!(LogicalButton::parse(b.name()), Some(b));
            assert!(b.label().eq_ignore_ascii_case(b.name()));
        }
        assert_eq!(LogicalButton::parse("Up"), Some(LogicalButton::Up));
        assert_eq!(LogicalButton::parse("SELECT"), Some(LogicalButton::Select));
        assert_eq!(LogicalButton::parse("u"), None);
        assert_eq!(LogicalButton::parse(""), None);
    }

    impl Nav {
        /// Arrived and given to the pages at `now_ms`; true if it moved them.
        fn press(&mut self, press: Press, now_ms: u64, recording: Option<Kind>) -> bool {
            self.arrive(press, now_ms, now_ms, None, recording);
            self.pressed(press, now_ms, now_ms, None, recording).moved
        }
    }

    /// The page left first as `press` arrives at `at`, and what it came to.
    fn land(nav: &mut Nav, press: Press, at: u64, pairing: Option<Ask>, recording: Option<Kind>) -> (Option<Page>, Pressed) {
        (nav.arrive(press, at, at, pairing, recording).left, nav.pressed(press, at, at, pairing, recording))
    }

    /// Where `press` leads from `page`, opened from the face.
    fn to(page: Page, press: Press) -> Page {
        let mut nav = Nav::new();
        nav.take(page, 0);
        nav.press(press, 0, None);
        nav.page()
    }

    #[test]
    fn the_four_places_open_from_the_face() {
        use LogicalButton::{Back, Down, Select, Up};
        for (button, page) in [(Down, Page::Sensor), (Up, Page::Utilities), (Select, Page::SportPicker), (Back, Page::Face)] {
            assert_eq!(to(Page::Face, short(button)), page, "{button:?}");
        }
    }

    #[test]
    fn up_and_down_loop_the_glances() {
        let n = GLANCES.len();
        for (i, &glance) in GLANCES.iter().enumerate() {
            assert_eq!(to(glance, short(LogicalButton::Down)), GLANCES[(i + 1) % n]);
            assert_eq!(to(glance, short(LogicalButton::Up)), GLANCES[(i + n - 1) % n]);
            assert_eq!(to(glance, short(LogicalButton::Back)), Page::Face);
        }
    }

    /// Every row opens its page, and Back returns to the list with that row still marked, then a
    /// step at a time to the face.
    #[test]
    fn every_row_opens_and_back_returns_a_step_at_a_time() {
        use LogicalButton::{Back, Down, Select, Up};
        let settings = UTILITIES.len() - 1;
        assert_eq!(UTILITIES[settings], Page::Settings, "last");
        for (list, down) in [(Page::Utilities, 0), (Page::Settings, settings)] {
            let mut nav = Nav::new();
            nav.press(short(Up), 0, None);
            if down > 0 {
                nav.press(short(Up), 0, None);
                nav.press(short(Select), 0, None);
            }
            let (rows, at) = nav.rows().unwrap();
            assert_eq!((nav.page(), rows, at), (list, Items::of(list.listed().unwrap().iter().copied().filter(|&p| p != Page::SetUp(Scope::Every)).map(Item::Open)), 0));
            for (i, &row) in rows.iter().enumerate() {
                assert_eq!(nav.rows(), Some((rows, i)));
                let act = nav.pressed(short(Select), 0, 0, Pairings::NONE, None).action;
                assert_eq!(act, if let Item::Open(Page::Picker(target)) = row { Some(Action::OpenPicker(target)) } else { None });
                assert_eq!(Item::Open(nav.page()), row);
                nav.back(0, None);
                assert_eq!((nav.page(), nav.rows()), (list, Some((rows, i))));
                nav.press(short(Down), 0, None);
            }
            assert_eq!(nav.rows(), Some((rows, 0)), "round to the first");
            nav.press(short(Back), 0, None);
            if list == Page::Settings {
                assert_eq!((nav.page(), nav.rows()), (Page::Utilities, Some((Items::of(UTILITIES.iter().copied().map(Item::Open)), settings))));
                nav.press(short(Back), 0, None);
            }
            assert_eq!(nav.page(), Page::Face);
        }
    }

    #[test]
    fn how_the_watch_would_look_is_seen_while_it_is_chosen() {
        let mut nav = Nav::new();
        let every = Scope::Every;
        nav.take(Page::Edit(every, Setting::Face), 0);
        assert_eq!(nav.trying(Tuning::SUPPLIED).choice(every, Setting::Face), 0);
        nav.press(short(LogicalButton::Down), 0, None);
        assert_eq!(nav.trying(Tuning::SUPPLIED).choice(every, Setting::Face), 1);
        nav.press(short(LogicalButton::Back), 0, None);
        assert_eq!(nav.trying(Tuning::SUPPLIED), Tuning::SUPPLIED);
    }

    /// A screen moved is still the one up, and the list comes back to it.
    #[test]
    fn a_sports_screen_is_moved_from_its_page() {
        use crate::workout::{HEART, RUN};
        let kind = Kind::Running;
        let mut nav = Nav::new();
        nav.take(Page::Screens(kind), 0);
        assert_eq!(nav.rows().unwrap().0[0], Item::Screen(kind, RUN));
        nav.press(short(LogicalButton::Select), 0, None);
        assert_eq!(nav.page(), Page::Screen(kind, RUN));
        assert_eq!(nav.rows().unwrap().0[..], [Arrange::Earlier, Arrange::Later, Arrange::Hide].map(|how| Item::Arrange(kind, RUN, how)));
        nav.press(short(LogicalButton::Down), 0, None);
        let mut tuning = Tuning::SUPPLIED;
        let Some(Action::Tune(change)) = nav.pressed(short(LogicalButton::Select), 0, 0, Pairings::NONE, None).action else { panic!("a change") };
        tuning.apply(change);
        nav.tuned(tuning, true);
        assert_eq!((nav.page(), tuning.screens().place(kind, RUN)), (Page::Screen(kind, RUN), Some(1)));
        nav.press(short(LogicalButton::Back), 0, None);
        let (rows, at) = nav.rows().unwrap();
        assert_eq!((nav.page(), rows[at]), (Page::Screens(kind), Item::Screen(kind, RUN)));
        assert_eq!(rows[rows.len() - 1], Item::ResetScreens(kind));
        assert!(rows.contains(&Item::Screen(kind, HEART)));
    }

    #[test]
    fn a_press_too_many_does_not_undo_a_hide_nor_move_a_screen() {
        use crate::screens::Screens;
        use crate::workout::LAP;
        use LogicalButton::{Back, Down, Select, Up};
        let kind = Kind::Running;
        let mut nav = Nav::new();
        let mut tuning = Tuning::SUPPLIED;
        nav.tuned(tuning, true);
        nav.take(Page::SetUp(Scope::Sport(kind)), 0);
        nav.up.row = Some(Item::Open(Page::Screens(kind)));
        let mut press = |nav: &mut Nav, button| {
            if let Some(Action::Tune(change)) = nav.pressed(short(button), 0, 0, Pairings::NONE, None).action {
                tuning.apply(change);
                nav.tuned(tuning, true);
            }
            (nav.page(), nav.rows().map(|(rows, at)| rows[at]), *tuning.screens())
        };
        let mut hidden = Screens::SUPPLIED;
        hidden.arrange(kind, LAP, Arrange::Hide);
        press(&mut nav, Select);
        press(&mut nav, Down);
        press(&mut nav, Select);
        press(&mut nav, Up);
        let list = |screens| (Page::Screens(kind), Some(Item::Screen(kind, LAP)), screens);
        assert_eq!(press(&mut nav, Select), list(hidden));
        assert_eq!(press(&mut nav, Select), (Page::Screen(kind, LAP), Some(Item::Arrange(kind, LAP, Arrange::Show)), hidden));
        hidden.arrange(kind, LAP, Arrange::Show);
        assert_eq!(press(&mut nav, Select), list(hidden));
        assert_eq!(press(&mut nav, Select).2, hidden);
        press(&mut nav, Back);
        press(&mut nav, Down);
        for _ in 0..2 {
            assert_eq!(press(&mut nav, Select), (Page::Screens(kind), Some(Item::ResetScreens(kind)), Screens::SUPPLIED), "its own again, the row still marked");
        }
    }

    /// Every page is reached by short presses alone.
    #[test]
    fn every_page_is_reached_without_a_hold() {
        let mut home = Nav::new();
        home.tuned(Tuning::SUPPLIED, true);
        let mut seen = vec![home];
        let key = |n: &Nav| std::format!("{:?}{:?}{:?}", n.up, n.path, n.sport);
        let mut keys = std::collections::HashSet::from([key(&home)]);
        let mut next = 0;
        while next < seen.len() {
            for button in LogicalButton::ALL {
                let mut nav = seen[next];
                nav.press(short(button), 0, None);
                if keys.insert(key(&nav)) {
                    seen.push(nav);
                }
            }
            next += 1;
        }
        for page in every_page() {
            assert!(seen.iter().any(|nav| nav.page() == page), "{page:?}");
        }
        for nav in seen {
            let mut home = nav;
            home.press(Press { button: LogicalButton::Back, long: true }, 0, None);
            assert_eq!(home.page(), Page::Face, "{nav:?}");
            let mut back = nav;
            let steps = (0..10).take_while(|_| back.page() != Page::Face && { back.press(short(LogicalButton::Back), 0, None); true }).count();
            assert!(steps <= 5, "{nav:?}");
        }
    }

    #[test]
    fn a_held_select_on_the_face_opens_the_last_sport() {
        let held = Press { button: LogicalButton::Select, long: true };
        let mut nav = Nav { sport: Kind::Squash, ..Nav::new() };
        assert!(nav.press(held, 0, None));
        assert_eq!((nav.page(), nav.workout_sport(None)), (Page::Workout, Kind::Squash));
        assert!(!nav.press(held, 0, None), "nothing on any other page");
    }

    /// A held Back is no answer to a pairing's question, which would only come back.
    #[test]
    fn a_held_back_leaves_a_pairings_question_up() {
        let mut nav = compared();
        assert_eq!(nav.pressed(Press { button: LogicalButton::Back, long: true }, 2_000, 2_000, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.page(), Page::Bluetooth);
    }

    /// A ring and a pairing cover whatever is up and give it back, a list its row.
    #[test]
    fn what_an_alert_covers_comes_back() {
        use LogicalButton::{Back, Down, Up};
        let mut nav = Nav::new();
        nav.press(short(Up), 0, None);
        nav.press(short(Down), 0, None);
        let list = nav.rows();
        nav.ring(0);
        nav.ring(0);
        assert_eq!(nav.page(), Page::Face);
        assert!(nav.ring_over(5_000));
        assert!(!nav.ring_over(5_000));
        assert_eq!((nav.page(), nav.rows(), nav.deadline_ms(None, None)), (Page::Utilities, list, Some(5_000 + LIST_MS)));

        // A pairing, a ring over it, and the pairing still asked once that is over.
        assert!(nav.show(Page::Bluetooth, 6_000));
        nav.ring(0);
        assert!(nav.ring_over(7_000));
        assert_eq!(nav.rows(), list);
        assert!(nav.show(Page::Bluetooth, 7_000));
        nav.tick(7_000, Some(COMPARE), None);
        nav.pressed(short(Back), 8_000, 8_000, Some(COMPARE), None);
        assert_eq!(nav.rows(), list, "its answer gives the list back");

        // A recording is up again for good once a pairing is done.
        let mut nav = Nav::new();
        nav.take(Page::Workout, 0);
        let run = Some(Kind::Cardio);
        assert!(nav.show(Page::Bluetooth, 1_000));
        nav.tick(1_000, Some(PASSKEY), run);
        assert_eq!(nav.tick(1_000 + BROUGHT_MS, None, run), Some(Page::Bluetooth));
        assert_eq!((nav.page(), nav.deadline_ms(None, run)), (Page::Workout, None));
        nav.press(short(Back), 20_000, run);
        assert_eq!(nav.page(), Page::Face);

        // A picker's scan stops as it is covered: the page it was opened from comes back.
        let mut nav = Nav::new();
        nav.take(Page::Sensor, 0);
        nav.take(Page::Picker(Target::HeartRate), 0);
        nav.ring(0);
        nav.ring_over(1_000);
        assert_eq!(nav.page(), Page::Sensor);
    }

    #[test]
    fn a_page_is_held_while_covered_and_not_once_left() {
        use LogicalButton::Back;
        let opened = || {
            let mut nav = Nav::new();
            nav.press(long(LogicalButton::Select), 0, None);
            nav
        };
        let mut nav = opened();
        assert!(nav.holds(Page::Workout));
        nav.ring(1_000);
        assert!(nav.page() == Page::Face && nav.holds(Page::Workout));
        assert!(nav.show(Page::Bluetooth, 2_000));
        nav.ring(3_000);
        assert!(nav.holds(Page::Workout), "under a ring over a pairing");
        nav.ring_over(4_000);
        assert_eq!(nav.page(), Page::Workout);
        nav.press(short(Back), 5_000, None);
        assert!(!nav.holds(Page::Workout));

        let mut nav = opened();
        nav.show(Page::Bluetooth, 1_000);
        nav.press(long(Back), 2_000, None);
        assert!(!nav.holds(Page::Workout), "left from what covered it");

        let mut nav = opened();
        assert_eq!(nav.tick(WORK_MS, None, None), Some(Page::Workout));
        assert!(!nav.holds(Page::Workout), "its wait over");

        let mut nav = opened();
        nav.ring(1_000);
        nav.to_face(2_000);
        assert!(!nav.holds(Page::Workout));
    }

    /// A sensor chosen leads to the page that shows it, or back to where its picker was opened.
    #[test]
    fn a_sensor_chosen_is_shown() {
        for (from, target, to) in [
            (Page::Sensor, Target::HeartRate, Page::Sensor),
            (Page::Settings, Target::HeartRate, Page::Sensor),
            (Page::Workout, Target::Rower, Page::Workout),
            (Page::Settings, Target::Rower, Page::Settings),
        ] {
            let mut nav = Nav::new();
            nav.take(from, 0);
            nav.take(Page::Picker(target), 0);
            nav.picked(target, 1_000);
            assert_eq!(nav.page(), to, "{from:?}");
            nav.back(2_000, None);
            assert_eq!(nav.page(), if from == Page::Settings && to == Page::Sensor { Page::Settings } else { Page::Face });
        }
    }

    /// Back from a recording is the face, though the sports were on the way to it.
    #[test]
    fn back_from_a_recording_steps_over_the_sports() {
        for (recording, to) in [(None, Page::SportPicker), (Some(Kind::Cardio), Page::Face)] {
            let mut nav = Nav::new();
            nav.press(short(LogicalButton::Select), 0, None);
            nav.press(short(LogicalButton::Select), 0, None);
            nav.press(short(LogicalButton::Back), 0, recording);
            assert_eq!(nav.page(), to);
        }
    }

    fn every_page() -> impl Iterator<Item = Page> {
        use Page::{About, Advanced, AlarmEditor, Edit, SetUp, Alarms, Battery, Bluetooth, Face, Picker, Sensor, Settings, SportPicker, System, Utilities, Workout};
        [Face, Alarms, Battery, Bluetooth, Sensor, Workout, Utilities, Settings, System, About, SportPicker, AlarmEditor, Picker(Target::HeartRate), Picker(Target::Rower)]
            .into_iter()
            .chain([Scope::Every, Scope::Sport(Kind::Cardio)].into_iter().flat_map(|s| [SetUp(s), Advanced(s), Edit(s, Setting::Horizon), Edit(s, Setting::Signal)]))
    }

    /// Each page names itself, no two alike.
    #[test]
    fn every_page_has_its_own_name() {
        let names: std::collections::BTreeSet<_> = every_page().map(Page::name).collect();
        // A page that is for one of several things has one name for them all.
        let kinds: Vec<_> = every_page().map(|p| core::mem::discriminant(&p)).fold(Vec::new(), |mut seen, d| {
            if !seen.contains(&d) {
                seen.push(d);
            }
            seen
        });
        assert_eq!(names.len(), kinds.len());
        assert_eq!(Page::Picker(Target::Rower).name(), "picker");
        assert_eq!(Page::SportPicker.name(), "sports");
    }

    /// GPS for Cardio through all three levels by short presses, and back a step at a time.
    #[test]
    fn gps_for_a_sport_is_set_at_every_level() {
        use LogicalButton::{Back, Down, Select, Up};
        let cardio = Scope::Sport(Kind::Cardio);
        let mut tuning = Tuning::default();
        let mut nav = Nav::new();
        nav.tuned(tuning, true);
        let mut press = |nav: &mut Nav, button| {
            if let Some(Action::Tune(change)) = nav.pressed(short(button), 0, 0, Pairings::NONE, None).action {
                tuning.apply(change);
                nav.tuned(tuning, true);
            }
            tuning
        };
        let row = |nav: &Nav| nav.rows().map(|(rows, at)| rows[at]);
        press(&mut nav, Select);
        press(&mut nav, Select);
        assert_eq!(nav.page(), Page::Workout, "use it");
        press(&mut nav, Select);
        assert_eq!((nav.page(), row(&nav)), (Page::SetUp(cardio), Some(Item::Mode(cardio))), "set it up");
        assert_eq!(press(&mut nav, Select).mode(cardio), Mode::OnFoot);
        assert_eq!((nav.page(), row(&nav)), (Page::SetUp(cardio), Some(Item::Mode(cardio))), "changed in place");
        press(&mut nav, Up);
        assert_eq!(row(&nav), Some(Item::Open(Page::Advanced(cardio))), "Advanced is last");
        press(&mut nav, Select);
        let everything: Vec<_> = [Setting::Movement, Setting::Band, Setting::Horizon, Setting::Signal].map(|s| Item::Setting(cardio, s)).into_iter().chain([Item::ResetGps(cardio)]).collect();
        assert_eq!(*nav.rows().unwrap().0, everything[..], "and has everything");
        press(&mut nav, Down);
        press(&mut nav, Down);
        press(&mut nav, Select);
        assert_eq!((nav.page(), row(&nav)), (Page::Edit(cardio, Setting::Horizon), Some(Item::Choice(cardio, Setting::Horizon, 1))));
        press(&mut nav, Down);
        press(&mut nav, Back);
        assert_eq!((nav.page(), row(&nav)), (Page::Advanced(cardio), Some(Item::Setting(cardio, Setting::Horizon))));
        press(&mut nav, Select);
        assert_eq!(row(&nav), Some(Item::Choice(cardio, Setting::Horizon, 1)), "Back kept nothing");
        press(&mut nav, Up);
        let set = press(&mut nav, Select);
        assert_eq!((nav.page(), set.value(cardio, Setting::Horizon), set.mode(cardio)), (Page::Advanced(cardio), 0, Mode::Custom));
        press(&mut nav, Down);
        press(&mut nav, Down);
        for _ in 0..2 {
            assert_eq!(row(&nav), Some(Item::ResetGps(cardio)));
            assert!(!press(&mut nav, Select).differs(cardio));
        }
        assert_eq!((nav.page(), row(&nav), nav.selects()), (Page::Advanced(cardio), Some(Item::ResetGps(cardio)), Some(Selects::Nothing)), "it stays, with nothing left to reset");
        press(&mut nav, Back);
        assert_eq!(row(&nav), Some(Item::Open(Page::Advanced(cardio))));
        press(&mut nav, Down);
        let modes = [(); 4].map(|()| press(&mut nav, Select).mode(cardio));
        assert_eq!(modes, [Mode::OnFoot, Mode::Faster, Mode::Off, Mode::OnFoot], "and GPS goes round");
        press(&mut nav, Back);
        assert_eq!(nav.page(), Page::Workout);
    }

    #[test]
    fn a_run_lapping_itself_is_switched_in_its_set_up() {
        use LogicalButton::{Down, Select};
        let run = Scope::Sport(Kind::Running);
        let mut tuning = Tuning::default();
        let mut nav = Nav { sport: Kind::Running, ..Nav::new() };
        nav.tuned(tuning, true);
        nav.take(Page::SetUp(run), 0);
        let row = Item::Setting(run, Setting::AutoLap);
        let rows = [Item::Mode(run), Item::Open(Page::Picker(Target::HeartRate)), row, Item::Open(Page::Screens(Kind::Running)), Item::Open(Page::Advanced(run))];
        assert_eq!(*nav.rows().unwrap().0, rows);
        nav.press(short(Down), 0, None);
        nav.press(short(Down), 0, None);
        for on in [true, false] {
            let Some(Action::Tune(change)) = nav.pressed(short(Select), 0, 0, Pairings::NONE, None).action else { panic!("a switch") };
            tuning.apply(change);
            nav.tuned(tuning, true);
            assert_eq!(tuning.plan(Kind::Running, true).auto_lap(), on);
            assert_eq!((nav.page(), nav.rows().map(|(rows, at)| rows[at])), (Page::SetUp(run), Some(row)), "changed in place");
        }
    }

    #[test]
    fn a_watch_without_the_receiver_offers_none_of_its_settings() {
        for kind in Kind::ALL {
            for gps in [true, false] {
                let mut nav = Nav { sport: kind, ..Nav::new() };
                nav.tuned(Tuning::SUPPLIED, gps);
                nav.take(Page::Workout, 0);
                nav.press(short(LogicalButton::Select), 0, None);
                let rows = nav.rows().unwrap().0;
                let scope = Scope::Sport(kind);
                let offers = gps && kind.takes_gps();
                assert_eq!(rows.contains(&Item::Mode(scope)), offers, "{kind:?}");
                assert_eq!(rows.contains(&Item::Open(Page::Advanced(scope))), offers, "{kind:?}");
                assert_eq!(rows.contains(&Item::Setting(scope, Setting::AutoLap)), offers && kind.laps_itself(), "{kind:?}");
                assert!(rows.contains(&Item::Open(Page::Picker(Target::HeartRate))));
                assert_eq!(rows.contains(&Item::Open(Page::Picker(Target::Rower))), kind.records_rower());
            }
        }
        let mut nav = Nav::new();
        nav.take(Page::Settings, 0);
        assert!(!nav.rows().unwrap().0.contains(&Item::Open(Page::SetUp(Scope::Every))));
    }

    /// Set-up is for before a start: Down in a recording is its own.
    #[test]
    fn a_recording_has_no_way_into_the_set_up() {
        let mut nav = Nav::new();
        nav.take(Page::Workout, 0);
        nav.press(short(LogicalButton::Down), 0, Some(Kind::Cardio));
        assert_eq!(nav.page(), Page::Workout);
    }

    #[test]
    fn only_the_workout_page_records() {
        assert_eq!(every_page().filter(|p| p.records()).collect::<Vec<_>>(), [Page::Workout]);
    }

    #[test]
    fn the_sport_picker_opens_from_the_face_and_opens_a_sport() {
        use LogicalButton::{Back, Down, Select, Up};
        for (i, sport) in Kind::ALL.into_iter().enumerate() {
            let mut nav = Nav::new();
            assert!(nav.press(short(Select), 1_000, None));
            assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::SportPicker, Some(1_000 + LIST_MS)));
            while nav.sport() != sport {
                assert!(nav.press(short(Down), 2_000, None));
                assert_eq!(nav.page(), Page::SportPicker);
            }
            assert!(nav.press(short(Up), 2_000, None));
            assert_eq!(nav.sport(), Kind::ALL[(i + Kind::ALL.len() - 1) % Kind::ALL.len()]);
            assert!(nav.press(short(Down), 3_000, None));
            assert_eq!(nav.deadline_ms(None, None), Some(3_000 + LIST_MS));
            for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Select] {
                assert!(!nav.press(Press { button, long: true }, 3_000, None));
                assert_eq!(action(Page::SportPicker, short(button), None), None);
            }
            assert!(nav.press(short(Select), 4_000, None));
            assert_eq!((nav.page(), nav.workout_sport(None)), (Page::Workout, sport));
            assert!(nav.press(short(Back), 5_000, None));
            assert_eq!((nav.page(), nav.sport()), (Page::SportPicker, sport));
            assert!(nav.press(short(Back), 7_000, None));
            assert_eq!(nav.page(), Page::Face);
            assert!(nav.press(short(Select), 8_000, None));
            assert_eq!(nav.tick(8_000 + LIST_MS - 1, None, None), None);
            assert_eq!(nav.tick(8_000 + LIST_MS, None, None), Some(Page::SportPicker));
            assert_eq!(nav.page(), Page::Face);
        }
    }

    #[test]
    fn select_goes_to_the_recording_while_one_runs() {
        let select = short(LogicalButton::Select);
        for recording in Kind::ALL {
            let mut nav = Nav::new();
            assert!(nav.press(select, 0, Some(recording)));
            assert_eq!((nav.page(), nav.workout_sport(Some(recording))), (Page::Workout, recording));
            for sport in Kind::ALL {
                assert_eq!(Nav { sport, ..nav }.workout_sport(Some(recording)), recording);
            }
        }
    }

    #[test]
    fn a_recording_begun_under_the_sport_picker_takes_its_place() {
        let mut nav = Nav::new();
        assert!(nav.press(short(LogicalButton::Select), 1_000, None));
        assert_eq!(nav.tick(2_000, None, None), None);
        assert_eq!(nav.tick(2_000, None, Some(Kind::Squash)), Some(Page::SportPicker));
        assert_eq!((nav.page(), nav.deadline_ms(None, Some(Kind::Squash))), (Page::Workout, None));
    }

    #[test]
    fn the_alarm_editor_opens_from_the_alarms_page_and_goes_after_minutes() {
        let mut nav = Nav::new();
        nav.take(Page::Alarms, 0);
        assert!(!nav.press(Press { button: LogicalButton::Select, long: true }, 1_000, None));
        assert!(nav.press(short(LogicalButton::Select), 2_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::AlarmEditor, Some(2_000 + WORK_MS)));
        nav.ring(0);
        assert_eq!(nav.page(), Page::Face, "a ring takes the glass from it");
    }

    /// Select on the sensor page opens the picker; there Up and Down move its cursor, Select takes a
    /// row and Back leaves for the sensor page; it waits as long as the sensor page.
    #[test]
    fn the_picker_opens_from_the_sensor_page_and_keeps_its_buttons() {
        use LogicalButton::{Back, Down, Select, Up};
        let mut nav = Nav::new();
        let picker = Page::Picker(Target::HeartRate);
        for (button, does) in [(Up, Some(Action::Move(-1))), (Down, Some(Action::Move(1))), (Select, Some(Action::Pick)), (Back, None)] {
            assert_eq!(action(picker, short(button), None), does);
            let mut nav = nav;
            nav.take(Page::Sensor, 0);
            nav.take(picker, 0);
            nav.press(short(button), 0, None);
            assert_eq!(nav.page(), if button == Back { Page::Sensor } else { picker }, "{button:?}");
        }
        nav.take(Page::Sensor, 0);
        assert_eq!(nav.pressed(Press { button: Select, long: true }, 500, 500, None, None), UNMOVED);
        let opened = Pressed { moved: true, opened: Some(picker), action: Some(Action::OpenPicker(Target::HeartRate)) };
        assert_eq!(nav.pressed(short(Select), 1_000, 1_000, None, None), opened);
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (picker, Some(1_000 + WORK_MS)));
        assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, None), None);
        assert_eq!(nav.tick(1_000 + WORK_MS, None, None), Some(picker));
        assert_eq!(nav.page(), Page::Face);
    }

    /// Each target's sensor has its own slot and is wanted under its own profile, the strap first.
    #[test]
    fn each_target_wants_its_own_sensor_in_its_own_slot() {
        use wrist_ble::policy::profile::Kind as Profile;
        let peer = PeerAddr { kind: wrist_ble::AddrKind::RANDOM, addr: wrist_ble::BdAddr::new([1, 2, 3, 4, 5, 6]) };
        let (strap, rower) = (Target::HeartRate.want(peer), Target::Rower.want(peer));
        assert_ne!(Target::HeartRate.slot(), Target::Rower.slot());
        assert_eq!((strap.profile.kind, rower.profile.kind), (Profile::HeartRate, Profile::Concept2));
        assert!(strap.priority < rower.priority);
        let heart_rate = wrist_ble::profiles::heart_rate::SERVICE;
        assert!(Target::HeartRate.advertised(None, [heart_rate].into_iter(), [].iter()));
        assert!(!Target::Rower.advertised(None, [heart_rate].into_iter(), [].iter()));
        assert!(Target::Rower.advertised(Some(b"PM5 430000001"), [].into_iter(), [].iter()));
        assert!(!Target::HeartRate.advertised(Some(b"PM5 430000001"), [].into_iter(), [].iter()));
    }

    #[test]
    fn select_on_the_bluetooth_page_opens_pairing_when_held_or_answers_the_comparison() {
        let select = short(LogicalButton::Select);
        let held = Press { button: LogicalButton::Select, long: true };
        let compare = Some(COMPARE);
        assert_eq!(action(Page::Bluetooth, select, None), None, "the row marked says");
        assert_eq!(action(Page::Bluetooth, held, None), Some(Action::TogglePairing));
        assert_eq!(action(Page::Bluetooth, select, compare), Some(Action::Compare(DIGITS, true)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), compare), Some(Action::Compare(DIGITS, false)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), None), None);
        for button in LogicalButton::ALL {
            assert_eq!(action(Page::Bluetooth, Press { button, long: true }, compare), None);
        }
        for page in [Page::Face, Page::Battery, Page::About] {
            for pairing in [None, compare] {
                for button in LogicalButton::ALL {
                    assert_eq!(action(page, short(button), pairing), None);
                }
                assert_eq!(action(page, held, pairing), None);
            }
        }
        for button in [LogicalButton::Up, LogicalButton::Down] {
            assert_eq!(action(Page::Bluetooth, short(button), compare), None);
        }
    }

    /// A key's trouble opens the Bluetooth page on the row that mends it.
    #[test]
    fn a_keys_trouble_opens_bluetooth_on_pairing() {
        for (trouble, row) in [(false, 0), (true, 1)] {
            let mut nav = Nav::new();
            nav.key_trouble(trouble);
            nav.take(Page::Bluetooth, 1_000);
            assert_eq!(nav.bluetooth(1_000, None), OnBluetooth::Rows(row));
        }
    }

    /// Whether the key was in trouble before the pairing or is found lost by it, and whether or not
    /// the pairing brought the page up.
    #[test]
    fn a_failed_pairing_leaves_bluetooth_on_pairing_while_a_key_is_in_trouble() {
        for (before, after, brought, row) in [(true, true, true, 1), (false, true, true, 1), (false, true, false, 1), (false, false, false, 0)] {
            let mut nav = Nav::new();
            nav.key_trouble(before);
            if !brought {
                nav.take(Page::Bluetooth, 0);
            }
            nav.show(Page::Bluetooth, 1_000);
            nav.tick(1_000, Some(COMPARE), None);
            let yes = nav.pressed(short(LogicalButton::Select), 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None);
            assert_eq!(yes.action, Some(Action::Compare(DIGITS, true)));
            nav.tick(3_000, None, None);
            nav.key_trouble(after);
            let back = 3_000 + SETTLE_MS;
            nav.tick(back, None, None);
            assert_eq!((nav.page(), nav.bluetooth(back, None)), (Page::Bluetooth, OnBluetooth::Rows(row)), "{before} {after} {brought}");
        }
    }

    /// As for a passkey, which is not compared, so nothing settles after it.
    #[test]
    fn bluetooth_brought_up_opens_on_pairing_while_a_key_is_in_trouble() {
        let mut nav = Nav::new();
        nav.key_trouble(true);
        nav.show(Page::Bluetooth, 1_000);
        assert_eq!(nav.rows().map(|(rows, at)| rows[at]), Some(Item::Pairing));
    }

    /// Select on the system page wears the watch the next way and stays there; no other press acts.
    #[test]
    fn select_on_the_system_page_changes_the_wear_and_stays() {
        let mut nav = Nav::new();
        nav.take(Page::System, 1_000);
        assert!(!nav.press(short(LogicalButton::Select), 2_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::System, Some(2_000 + LIST_MS)));
        for pairing in [None, Some(COMPARE)] {
            assert_eq!(action(Page::System, short(LogicalButton::Select), pairing), Some(Action::NextWear));
            for button in LogicalButton::ALL {
                assert_eq!(action(Page::System, Press { button, long: true }, pairing), None);
                if button != LogicalButton::Select {
                    assert_eq!(action(Page::System, short(button), pairing), None);
                }
            }
        }
    }

    /// A press as a page's wait ends finds the face, as one after the page had gone would.
    #[test]
    fn a_press_past_a_pages_wait_goes_to_the_face() {
        use LogicalButton::{Down, Select};
        let mut nav = Nav::new();
        nav.take(Page::Bluetooth, 1_000);
        let due = 1_000 + LIST_MS;
        assert_eq!((nav.at(due - 1, None, None), nav.at(due, None, None)), (Page::Bluetooth, Page::Face));
        assert_eq!(nav.at(due, Some(COMPARE), None), Page::Bluetooth);
        assert_eq!(land(&mut nav, short(Select), due - 1, None, None), (None, SWITCHED));
        let due = due - 1 + LIST_MS;
        let opened = |page| Pressed { moved: true, opened: Some(page), action: None };
        let mut late = nav;
        assert_eq!(land(&mut late, short(Select), due, None, None), (Some(Page::Bluetooth), opened(Page::SportPicker)));
        assert_eq!((late.page(), late.deadline_ms(None, None)), (Page::SportPicker, Some(due + LIST_MS)));
        let mut late = nav;
        assert_eq!(land(&mut late, short(Down), due, None, None), (Some(Page::Bluetooth), opened(Page::Sensor)));
        // A pairing's digits keep their page, and a recording its own, however late the press.
        assert_eq!(nav.arrive(short(Select), u64::MAX, u64::MAX, Some(COMPARE), None).left, None);
        nav.take(Page::Workout, 0);
        assert_eq!(land(&mut nav, short(Select), u64::MAX, None, Some(Kind::Cardio)), (None, UNMOVED));
    }

    #[test]
    fn a_pairing_asked_as_a_ring_ends_is_shown_whichever_is_noticed_first() {
        for ring_first in [true, false] {
            for under in [Page::Utilities, Page::Bluetooth, Page::Face] {
                let mut nav = Nav::new();
                if under != Page::Face {
                    nav.take(under, 0);
                }
                nav.ring(500);
                if ring_first {
                    assert!(nav.ring_over(1_000));
                }
                nav.show(Page::Bluetooth, 1_000);
                assert!(!nav.ring_over(1_000));
                let beneath = Some(under).filter(|p| !matches!(p, Page::Face | Page::Bluetooth));
                assert_eq!((nav.page(), nav.under(None)), (Page::Bluetooth, beneath));
                let due = nav.deadline_ms(None, None).unwrap();
                let mut late = nav;
                assert!(late.tick(due, None, None).is_some());
                assert_eq!(late.page(), beneath.unwrap_or(Page::Face), "and it leaves when it is due");
                assert!(late.deadline_ms(None, None).is_none_or(|next| next > due));
                nav.back(2_000, None);
                assert_eq!(nav.page(), beneath.unwrap_or(Page::Face));
            }
        }
    }

    #[test]
    fn a_page_gone_to_during_a_ring_stays_after_it() {
        let mut nav = Nav::new();
        nav.ring(500);
        nav.take(Page::Battery, 1_000);
        assert!(!nav.ring_over(2_000));
        assert_eq!(nav.page(), Page::Battery);
    }

    /// A press since a pairing's page gave back what it covered is that page's, and not its own.
    #[test]
    fn a_press_past_a_brought_pages_wait_goes_to_what_it_covered() {
        for (under, taker) in [(Page::AlarmEditor, Taker::AlarmEditor), (Page::Workout, Taker::Workout), (Page::Utilities, Taker::Pages)] {
            let mut nav = Nav::new();
            nav.take(under, 0);
            nav.show(Page::Bluetooth, 1_000);
            let at = 1_000 + BROUGHT_MS;
            let seen = at + SEEN_MS;
            assert_eq!(nav.arrive(short(LogicalButton::Back), seen, seen, None, None), Arrival { left: Some(Page::Bluetooth), up: under, taker });
            nav.back(at, None);
            assert_eq!(nav.page(), Page::Face, "one step from {under:?}");
        }
    }

    #[test]
    fn each_press_has_one_taker() {
        for page in every_page() {
            for button in LogicalButton::ALL {
                let of = |long| Taker::of(page, Press { button, long });
                let back = button == LogicalButton::Back;
                let (short, held) = match page {
                    Page::Picker(_) if back => (Taker::PickerBack, Taker::Pages),
                    Page::AlarmEditor => (Taker::AlarmEditor, if back { Taker::Pages } else { Taker::AlarmEditor }),
                    Page::Workout => (Taker::Workout, if back { Taker::Pages } else { Taker::Workout }),
                    _ => (Taker::Pages, Taker::Pages),
                };
                assert_eq!((of(false), of(true)), (short, held), "{page:?} {button:?}");
            }
        }
    }

    /// Every way the page changes but a press leaves a button already down without a page.
    #[test]
    fn a_button_down_as_the_page_changes_by_itself_does_nothing() {
        let select = short(LogicalButton::Select);
        let mut nav = Nav::new();
        nav.press(short(LogicalButton::Up), 5, None);
        nav.back(5, None);
        nav.take(Page::System, 5);
        nav.picked(Target::HeartRate, 5);
        assert!(nav.meant(0), "presses do not count");
        // From now on each change is at its own time, and a press from just before it is nobody's.
        let changed = |nav: &Nav, at: u64, now: u64, recording| {
            let seen = at + SEEN_MS;
            assert!(nav.meant(seen) && !nav.meant(seen - 1), "{nav:?}");
            for press in [select, Press { long: true, ..select }, short(LogicalButton::Back)] {
                let mut early = *nav;
                assert_eq!(early.arrive(press, seen - 1, now + SEEN_MS, None, recording).taker, Taker::Nobody);
                assert_eq!((early.page(), early.pressed_at_ms), (nav.page(), now + SEEN_MS), "its wait starts again");
                assert_ne!(early.arrive(press, seen, now + SEEN_MS, None, recording).taker, Taker::Nobody);
            }
        };
        nav.ring(10);
        changed(&nav, 10, 10, None);
        nav.ring_over(20);
        changed(&nav, 20, 20, None);
        assert!(!nav.ring_over(25) && nav.meant(20 + SEEN_MS));
        nav.show(Page::Bluetooth, 30);
        changed(&nav, 30, 30, None);
        assert!(!nav.show(Page::Bluetooth, 40) && nav.meant(30 + SEEN_MS));
        // However late it is noticed, the page changed when its wait ended.
        let due = 40 + BROUGHT_MS;
        assert!(nav.tick(due + 70, None, None).is_some());
        changed(&nav, due, due + 70, None);
        nav.take(Page::SportPicker, due + 80);
        nav.tick(due + 90, None, Some(Kind::Cardio));
        assert_eq!(nav.page(), Page::Workout);
        changed(&nav, due + 90, due + 90, Some(Kind::Cardio));
        // Digits that come up on the page already there.
        let mut nav = Nav::new();
        nav.take(Page::Bluetooth, 0);
        nav.tick(5_000, Some(COMPARE), None);
        assert_eq!(nav.arrive(short(LogicalButton::Back), 4_900, 5_100, Some(COMPARE), None).taker, Taker::Nobody, "no answer");
    }

    /// A page given back, or gone back to, is the wearer's, with its own wait; and a pairing over
    /// brings the rows back on the Bluetooth page alone.
    #[test]
    fn a_page_left_by_the_watch_or_the_wearer_leaves_nothing_of_it() {
        let brought = || {
            let mut nav = Nav::new();
            nav.take(Page::Utilities, 0);
            nav.show(Page::Bluetooth, 1_000);
            nav
        };
        let own = |nav: &Nav, at: u64| assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Utilities, Some(at + LIST_MS)));
        let mut nav = brought();
        nav.back(2_000, None);
        own(&nav, 2_000);
        let mut nav = brought();
        let due = nav.deadline_ms(None, None).unwrap();
        nav.tick(due, None, None);
        own(&nav, due);
        let mut nav = brought();
        nav.press(Press { button: LogicalButton::Back, long: true }, 2_000, None);
        nav.show(Page::Bluetooth, 3_000);
        nav.back(4_000, None);
        assert_eq!(nav.page(), Page::Face, "a held Back forgot the way");

        let mut nav = brought();
        nav.tick(1_000, Some(COMPARE), None);
        nav.tick(5_000, None, None);
        nav.back(5_100, None);
        nav.tick(5_000 + SETTLE_MS, None, None);
        assert!(nav.meant(5_000 + SETTLE_MS), "nothing changed on the list");
    }

    #[test]
    fn each_glance_knows_its_place_and_nothing_else_has_one() {
        let mut nav = Nav::new();
        assert_eq!(nav.glance_at(), None, "the face");
        nav.press(short(LogicalButton::Down), 0, None);
        for at in 0..GLANCES.len() {
            assert_eq!(nav.glance_at(), Some((at, GLANCES.len())));
            nav.press(short(LogicalButton::Down), 0, None);
        }
        assert_eq!(nav.glance_at().map(|(at, _)| at), Some(0), "and round");
    }

    #[test]
    fn the_sports_open_on_the_last_chosen() {
        let mut nav = Nav::new();
        for button in [LogicalButton::Select, LogicalButton::Down, LogicalButton::Down] {
            nav.press(short(button), 0, None);
        }
        let marked = |nav: &Nav| nav.rows().map(|(rows, at)| rows[at]);
        let chosen = marked(&nav);
        assert_ne!(chosen, nav.rows().map(|(rows, _)| rows[0]));
        nav.press(short(LogicalButton::Back), 0, None);
        nav.press(short(LogicalButton::Select), 0, None);
        assert_eq!(marked(&nav), chosen);
        let (rows, _) = nav.rows().unwrap();
        let names: std::collections::BTreeSet<_> = rows.iter().map(|r| r.name()).collect();
        assert_eq!(names.len(), rows.len(), "the console tells them apart");
    }

    /// The second of two quick presses that stop a ring does nothing to the page it covered.
    #[test]
    fn a_double_press_on_a_ring_stops_at_the_ring() {
        for under in [Page::AlarmEditor, Page::Workout, Page::System] {
            let mut nav = Nav::new();
            nav.take(under, 0);
            nav.ring(1_000);
            nav.ring_over(4_000);
            assert_eq!(nav.arrive(short(LogicalButton::Select), 4_100, 4_200, None, None).taker, Taker::Nobody, "{under:?}");
        }
    }

    /// A comparison given up on: Select pushed while its page has no rows, and let go after,
    /// neither acts on one nor reaches the page under it.
    #[test]
    fn select_pushed_as_a_pairing_ends_does_nothing() {
        let select = short(LogicalButton::Select);
        for under in [Page::Bluetooth, Page::AlarmEditor, Page::Workout, Page::System, Page::Utilities] {
            for noticed in [true, false] {
                let mut nav = Nav::new();
                nav.take(under, 0);
                nav.show(Page::Bluetooth, 1_000);
                nav.tick(1_000, Some(COMPARE), None);
                nav.tick(5_000, None, None);
                let over = 5_000 + SETTLE_MS;
                if noticed {
                    nav.tick(over, None, None);
                }
                let seen = over + SEEN_MS;
                for down in [over - 1, seen - 1, seen] {
                    let mut nav = nav;
                    let taker = nav.arrive(select, down, seen + 200, None, None).taker;
                    assert_eq!((nav.page(), taker == Taker::Nobody), (under, down < seen), "{under:?}, noticed {noticed}");
                }
            }
        }
    }

    /// Back has nothing to do with the switch: pushed as that comes back, it is heard.
    #[test]
    fn back_pushed_as_the_switch_comes_back_is_heard() {
        for long in [false, true] {
            for down in (5_000..5_000 + SETTLE_MS + 2 * SEEN_MS).step_by(50) {
                let mut nav = Nav::new();
                nav.take(Page::Utilities, 0);
                nav.show(Page::Bluetooth, 1_000);
                nav.tick(1_000, Some(COMPARE), None);
                nav.press(short(LogicalButton::Select), 4_000, None);
                nav.tick(5_000, None, None);
                let made = down + if long { 1_000 } else { 150 };
                nav.tick(made, None, None);
                let back = Press { button: LogicalButton::Back, long };
                assert_eq!(nav.arrive(back, down, made, None, None).taker, Taker::Pages, "{down}, long {long}");
            }
        }
    }

    #[test]
    fn a_hold_scrolls_only_the_page_it_was_meant_for() {
        let mut nav = Nav::new();
        assert!(nav.scrolls(0, false, false) && !nav.scrolls(0, true, false) && !nav.scrolls(0, false, true));
        nav.show(Page::Bluetooth, 1_000);
        assert!(!nav.scrolls(1_000, false, false) && nav.scrolls(1_000 + SEEN_MS, false, false));
    }

    /// The console's profile is measured on the face, with nothing to give back.
    #[test]
    fn the_profiles_face_stays() {
        for under in [Page::Sensor, Page::Workout, Page::AlarmEditor, Page::SportPicker, Page::Bluetooth] {
            let mut nav = Nav::new();
            nav.take(under, 0);
            nav.tick(0, Some(COMPARE), None);
            nav.to_face(1_000);
            assert!(!nav.ring_over(1_001) && !nav.comparing(), "{under:?}");
            nav.tick(1_001, None, None);
            assert_eq!((nav.page(), nav.under(None)), (Page::Face, None), "{under:?}");
        }
    }

    /// A page the watch brought up over the sports, gone once a workout is recorded, does not give
    /// them back.
    #[test]
    fn the_sports_do_not_come_back_during_a_recording() {
        let mut nav = Nav::new();
        nav.take(Page::SportPicker, 0);
        nav.show(Page::Bluetooth, 1_000);
        let due = nav.deadline_ms(None, Some(Kind::Cardio)).unwrap();
        assert_eq!(nav.at(due, None, Some(Kind::Cardio)), Page::Face);
        nav.tick(due, None, Some(Kind::Cardio));
        assert_eq!(nav.page(), Page::Face);
    }

    /// A page opened over a list by itself, a list too, gives back the row that was marked.
    #[test]
    fn each_list_on_the_way_keeps_its_own_row() {
        use LogicalButton::{Back, Down, Select, Up};
        let mut nav = Nav::new();
        nav.press(short(Up), 0, None);
        nav.press(short(Up), 0, None);
        let utilities = nav.rows();
        nav.press(short(Select), 0, None);
        nav.press(short(Down), 0, None);
        let settings = nav.rows();
        nav.show(Page::SportPicker, 0);
        nav.press(short(Down), 0, None);
        nav.press(short(Back), 0, None);
        assert_eq!((nav.page(), nav.rows()), (Page::Settings, settings));
        nav.press(short(Back), 0, None);
        assert_eq!((nav.page(), nav.rows()), (Page::Utilities, utilities));
    }

    #[test]
    fn back_goes_to_the_page_under() {
        for recording in [None, Some(Kind::Cardio)] {
            for walk in 0..4_u32.pow(6) {
                let mut nav = Nav::new();
                for step in 0..6 {
                    nav.press(short(LogicalButton::ALL[(walk / 4_u32.pow(step) % 4) as usize]), 0, recording);
                }
                let under = nav.under(recording);
                nav.back(0, recording);
                assert_eq!(nav.page(), under.unwrap_or(Page::Face));
            }
        }
    }

    const UNMOVED: Pressed = Pressed { moved: false, opened: None, action: None };
    const SWITCHED: Pressed = Pressed { action: Some(Action::ToggleBluetooth), ..UNMOVED };

    /// On the Bluetooth page, a comparison seen at 1 s.
    fn compared() -> Nav {
        let mut nav = Nav::new();
        nav.show(Page::Bluetooth, 0);
        assert_eq!(nav.tick(1_000, Some(COMPARE), None), None);
        assert!(!nav.settling(1_000));
        nav
    }

    /// As [`compared`], a press that answers nothing having come at 2 s.
    fn attended() -> Nav {
        let mut nav = compared();
        assert_eq!(nav.pressed(Press { button: LogicalButton::Select, long: true }, 2_000, 2_000, Some(COMPARE), None), UNMOVED);
        nav
    }

    /// The wearer's yes at `at` to the digits of [`compared`], and the pairing then waiting on
    /// the other device, as it does until that one finishes it.
    fn yes(nav: &mut Nav, at: u64) {
        assert_eq!(nav.pressed(short(LogicalButton::Select), at, at, Some(COMPARE), None).action, Some(Action::Compare(DIGITS, true)));
        assert_eq!(nav.tick(at + 5, Pairing::Waiting, None), None);
        assert_eq!((nav.withheld(at + 5), nav.settling(at + 5), nav.comparing()), (Some(Withheld::Finishing), false, false));
    }

    /// A Select meant as a comparison's answer, landing once its pairing has ended, is not the
    /// radio's switch, whoever saw it end first.
    #[test]
    fn select_is_not_the_switch_just_after_a_comparison() {
        let select = short(LogicalButton::Select);
        let mut nav = compared();
        assert_eq!(nav.tick(3_000, None, None), None);
        assert!(nav.settling(3_000) && nav.settling(3_000 + SETTLE_MS - 1));
        assert_eq!(nav.withheld(3_000), Some(Withheld::Over));
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None), UNMOVED);

        let mut nav = compared();
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None), UNMOVED);
    }

    /// A held Select meant for a comparison, landing late, opens no pairing window until that
    /// pairing has ended and settled.
    #[test]
    fn a_held_select_opens_no_pairing_until_a_compared_pairing_has_settled() {
        let held = Press { button: LogicalButton::Select, long: true };
        let mut nav = compared();
        yes(&mut nav, 2_000);
        assert_eq!(nav.pressed(held, 3_000, 3_000, Pairing::Waiting, None), UNMOVED);
        assert_eq!(nav.tick(4_000, None, None), None);
        assert_eq!(nav.pressed(held, 4_000, 4_000, None, None), UNMOVED);
        assert_eq!(nav.pressed(held, 4_000 + SETTLE_MS - 1, 4_000 + SETTLE_MS - 1, None, None), UNMOVED);
        assert_eq!(nav.pressed(held, 4_000 + SETTLE_MS, 4_000 + SETTLE_MS, None, None).action, Some(Action::TogglePairing));
    }

    /// A held Select is pairing's on either row, and while a pairing asks, goes on or has just
    /// ended the rows are out of sight, so no press moves or acts on them.
    #[test]
    fn bluetooths_rows_turn_the_radio_and_pairing_while_they_are_seen() {
        let press = |nav: &mut Nav, button, long, pairing: Pairing| {
            let action = nav.pressed(Press { button, long }, 60_000, 60_000, pairing, None).action;
            (action, nav.rows().map(|(rows, at)| rows[at]), nav.page())
        };
        let on = |row, action| (action, Some(row), Page::Bluetooth);
        let mut nav = Nav::new();
        nav.take(Page::Bluetooth, 60_000);
        for (row, action, next) in [(Item::Radio, Action::ToggleBluetooth, LogicalButton::Down), (Item::Pairing, Action::TogglePairing, LogicalButton::Up)] {
            assert_eq!(press(&mut nav, LogicalButton::Select, false, Pairing::None), on(row, Some(action)));
            assert_eq!(press(&mut nav, LogicalButton::Select, true, Pairing::None), on(row, Some(Action::TogglePairing)));
            for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Select] {
                assert_eq!(press(&mut nav.clone(), button, false, Pairing::Asking(PASSKEY)), on(row, None), "{button:?} under a passkey");
            }
            press(&mut nav, next, false, Pairing::None);
        }
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Select] {
            let mut nav = compared();
            assert_eq!(press(&mut nav, button, false, Pairing::Waiting), on(Item::Radio, None), "{button:?} while it goes on");
            assert_eq!(press(&mut nav, button, false, Pairing::None), on(Item::Radio, None), "{button:?} as it ends");
        }
    }

    /// Answered, a pairing is the other device's to finish, in seconds or most of a minute: the
    /// rows stay away, and the page up, until [`SETTLE_MS`] after it has, whoever sees that first.
    #[test]
    fn the_rows_wait_for_an_answered_pairing_to_end() {
        let select = short(LogicalButton::Select);
        for waiting in [Pairing::Waiting, Pairing::Asking(PASSKEY)] {
            for gap in [700, SETTLE_MS, 3_500, 25_000, FINISH_MS - 6] {
                let mut nav = compared();
                yes(&mut nav, 2_000);
                let ends = 2_005 + gap;
                assert_eq!(nav.deadline_ms(None, None), Some(2_005 + FINISH_MS));
                assert_eq!(nav.at(ends - 1, None, None), Page::Bluetooth);
                assert_eq!(nav.pressed(select, ends - 1, ends - 1, waiting, None), UNMOVED, "{gap}");
                assert_eq!(nav.tick(ends - 1, waiting, None), None);
                assert_eq!(nav.withheld(ends - 1), Some(Withheld::Finishing));
                let mut pressed = nav;
                assert_eq!(nav.tick(ends, None, None), None);
                assert_eq!(pressed.pressed(select, ends, ends, None, None), UNMOVED, "{gap}");
                for nav in [&mut nav, &mut pressed] {
                    assert_eq!((nav.withheld(ends), nav.withheld(ends + SETTLE_MS - 1)), (Some(Withheld::Over), Some(Withheld::Over)));
                    assert_eq!(nav.pressed(select, ends + 700, ends + 700, None, None), UNMOVED, "{gap}");
                    assert_eq!(nav.tick(ends + SETTLE_MS, None, None), None);
                    assert_eq!(nav.withheld(ends + SETTLE_MS), None);
                    assert_eq!(nav.pressed(select, ends + SETTLE_MS, ends + SETTLE_MS, None, None), SWITCHED, "{gap}");
                }
            }
        }
    }

    /// A core that never says the pairing ended does not keep the rows for ever.
    #[test]
    fn an_answered_pairing_is_waited_for_no_longer_than_the_core_lets_one_run() {
        let select = short(LogicalButton::Select);
        let mut nav = compared();
        yes(&mut nav, 2_000);
        assert_eq!(FINISH_MS, 60_000);
        let stale = 2_005 + FINISH_MS;
        assert_eq!(nav.tick(stale - 1, Pairing::Waiting, None), None);
        assert_eq!(nav.withheld(stale - 1), Some(Withheld::Finishing));
        let mut pressed = nav;
        assert_eq!(nav.tick(stale, Pairing::Waiting, None), None);
        assert_eq!(pressed.pressed(select, stale, stale, Pairing::Waiting, None), UNMOVED);
        for nav in [&mut nav, &mut pressed] {
            assert_eq!((nav.withheld(stale), nav.deadline_ms(None, None)), (Some(Withheld::Over), Some(stale + SETTLE_MS)));
            assert_eq!(nav.tick(stale + SETTLE_MS, Pairing::Waiting, None), None);
            assert_eq!(nav.pressed(select, stale + SETTLE_MS, stale + SETTLE_MS, Pairing::Waiting, None), SWITCHED);
        }
    }

    /// Answered where nobody pressed, as from the console: the page waits for the pairing's end,
    /// says so, and goes.
    #[test]
    fn a_pairing_answered_elsewhere_keeps_its_page_until_it_ends() {
        let mut nav = compared();
        assert_eq!(nav.tick(2_000, Pairing::Waiting, None), None);
        assert_eq!(nav.tick(2_000 + 3 * BROUGHT_MS, Pairing::Waiting, None), None);
        assert_eq!(nav.tick(40_000, None, None), None);
        assert_eq!((nav.page(), nav.withheld(40_000)), (Page::Bluetooth, Some(Withheld::Over)));
        assert_eq!(nav.tick(40_000 + SETTLE_MS, None, None), Some(Page::Bluetooth));
        // Asked again before it ends, it is a comparison again.
        let mut nav = compared();
        yes(&mut nav, 2_000);
        nav.tick(3_000, Some(COMPARE), None);
        assert!(nav.comparing() && nav.withheld(3_000).is_none());
    }

    #[test]
    fn a_pairing_is_what_the_cores_status_says() {
        use wrist_ble::Millis;
        let pairing = |ask| Pairing::of(PhoneStatus::Pairing { ask, left: Millis(1) });
        assert_eq!((pairing(None), pairing(Some(COMPARE)), pairing(Some(PASSKEY))), (Pairing::Waiting, Pairing::Asking(COMPARE), Pairing::Asking(PASSKEY)));
        assert_eq!((Pairing::Waiting.ask(), Pairing::None.ask(), Pairing::Asking(PASSKEY).ask()), (None, None, Some(PASSKEY)));
        for phone in [PhoneStatus::Off, PhoneStatus::Connected, PhoneStatus::Securing, PhoneStatus::Unsecured { since: Millis(0) }, PhoneStatus::Discoverable { interval_ms: None }] {
            assert_eq!(Pairing::of(phone), Pairing::None, "{phone:?}");
        }
        assert_eq!((Pairing::from(None), Pairing::from(Some(COMPARE))), (Pairing::None, Pairing::Asking(COMPARE)));
    }

    #[test]
    fn select_is_the_switch_again_once_a_comparison_has_settled() {
        let select = short(LogicalButton::Select);
        let mut nav = attended();
        nav.tick(3_000, None, None);
        assert!(!nav.settling(3_000 + SETTLE_MS));
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS, 3_000 + SETTLE_MS, None, None), SWITCHED);
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS, 3_000 + SETTLE_MS, None, None), SWITCHED);
        // Asked again, the wait starts when that one goes.
        let mut nav = compared();
        nav.tick(3_000, None, None);
        nav.tick(4_000, Some(COMPARE), None);
        assert!(!nav.settling(4_000));
        yes(&mut nav, 4_000 + READ_MS);
        nav.tick(6_400, None, None);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS - 1, 6_400 + SETTLE_MS - 1, None, None), UNMOVED);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS, 6_400 + SETTLE_MS, None, None), SWITCHED);
    }

    /// Only the rows wait: Back, and the other pages' Select, do as ever.
    #[test]
    fn a_comparison_just_gone_holds_up_only_the_rows() {
        let back = short(LogicalButton::Back);
        let (mut settling, mut settled) = (compared(), Nav::new());
        settled.show(Page::Bluetooth, 0);
        assert_eq!(settling.pressed(back, 3_000, 3_000, None, None), settled.pressed(back, 3_000, 3_000, None, None));
        assert_eq!(settling.page(), settled.page());
        let mut nav = compared();
        nav.tick(3_000, None, None);
        nav.take(Page::System, 3_000);
        assert_eq!(nav.pressed(short(LogicalButton::Select), 3_100, 3_100, None, None).action, Some(Action::NextWear));
    }

    /// The page is drawn again when its rows come back, and no sooner than its own wait asks
    /// on any other page.
    #[test]
    fn the_rows_coming_back_are_a_deadline_on_the_bluetooth_page() {
        let mut nav = attended();
        assert_eq!(nav.deadline_ms(Some(COMPARE), None), None);
        nav.tick(3_000, None, None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.deadline_ms(Some(PASSKEY), None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS - 1, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS, None, None), None);
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Bluetooth, Some(3_000 + BROUGHT_MS)));
        assert_eq!(nav.deadline_ms(Some(PASSKEY), None), None);

        // Gone long after the page was last shown.
        let mut late = attended();
        let gone = 1_000 + 30_000;
        assert_eq!(late.tick(gone, None, None), None);
        assert!(late.settling(gone));
        assert_eq!(late.deadline_ms(None, None), Some(gone + SETTLE_MS));
        assert_eq!(late.tick(gone + SETTLE_MS, None, None), None);
        assert_eq!(late.tick(gone + BROUGHT_MS - 1, None, None), None);
        assert_eq!(late.tick(gone + BROUGHT_MS, None, None), Some(Page::Bluetooth));
        let mut away = compared();
        away.take(Page::Battery, 2_000);
        away.tick(5_000, None, None);
        assert_eq!(away.deadline_ms(None, None), Some(2_000 + GLANCE_MS));
    }

    /// A comparison nobody pressed at, as an unanswered one on battery, takes its page with it:
    /// no row is left live to a press in the dark on a page the wearer never went to.
    #[test]
    fn a_comparison_nobody_pressed_at_takes_its_page_with_it() {
        let select = short(LogicalButton::Select);
        let gone = 1_000 + 30_000;
        let mut nav = compared();
        assert_eq!(nav.tick(gone, None, None), None);
        assert!(nav.settling(gone));
        assert_eq!(nav.deadline_ms(None, None), Some(gone + SETTLE_MS));
        assert_eq!(nav.tick(gone + SETTLE_MS - 1, None, None), None);
        let (mut late, mut there) = (nav, nav);
        assert_eq!(nav.tick(gone + SETTLE_MS, None, None), Some(Page::Bluetooth));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Face, None));
        assert_eq!(land(&mut late, select, gone + SETTLE_MS, None, None).0, Some(Page::Bluetooth));
        assert_eq!(late.page(), Page::SportPicker);
        // A press while it says so is someone at the watch: the page waits as from any press.
        assert_eq!(there.pressed(select, gone + 500, gone + 500, None, None), UNMOVED);
        assert_eq!(there.tick(gone + SETTLE_MS, None, None), None);
        assert_eq!(there.pressed(select, gone + SETTLE_MS, gone + SETTLE_MS, None, None), SWITCHED);
        assert_eq!(there.deadline_ms(None, None), Some(gone + SETTLE_MS + BROUGHT_MS));
        // So is its answer.
        let mut nav = compared();
        yes(&mut nav, 1_000 + READ_MS);
        assert_eq!(nav.tick(3_500, None, None), None);
        assert_eq!(nav.tick(3_500 + BROUGHT_MS - 1, None, None), None);
        assert_eq!(nav.tick(3_500 + BROUGHT_MS, None, None), Some(Page::Bluetooth));
        // A page the wearer pressed to is theirs, whatever comes and goes on it.
        let mut nav = Nav::new();
        nav.take(Page::Bluetooth, 300);
        assert!(!nav.show(Page::Bluetooth, 1_000));
        nav.tick(1_000, Some(COMPARE), None);
        assert_eq!(nav.tick(3_000, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + LIST_MS));
    }

    /// A comparison that comes under a press, as one starting while a workout is: Select is not
    /// "it matches" until the digits have been on the glass a moment, though Back is "no match"
    /// at once.
    #[test]
    fn select_is_not_the_answer_to_digits_that_have_just_come() {
        let (select, back) = (short(LogicalButton::Select), short(LogicalButton::Back));
        let yes = Pressed { action: Some(Action::Compare(DIGITS, true)), ..UNMOVED };
        let no = Pressed { moved: true, opened: None, action: Some(Action::Compare(DIGITS, false)) };
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 1_000, 1_000, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS - 1, 1_000 + READ_MS - 1, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None), yes);
        assert_eq!(compared().pressed(back, 1_000, 1_000, Some(COMPARE), None), no);
        // From when the press was made: one already down as they came is no yes however late
        // it is let go.
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 900, 1_300 + READ_MS, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS - 1, 1_400 + READ_MS, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_500 + READ_MS, Some(COMPARE), None), yes);
        // Asked but not yet drawn, however long: a press is no pass of the display.
        let mut nav = Nav::new();
        nav.show(Page::Bluetooth, 0);
        assert_eq!(nav.pressed(select, 500, 500, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 500 + READ_MS, 500 + READ_MS, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(back, 600 + READ_MS, 600 + READ_MS, Some(COMPARE), None), no);
        // Other digits are another comparison, as is one asked again.
        let other = SixDigits::from_low_digits(2);
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 5_000, 5_000, Some(Ask::Compare(other)), None), UNMOVED);
        nav.tick(5_000, Some(Ask::Compare(other)), None);
        assert_eq!(nav.pressed(select, 5_000 + READ_MS - 1, 5_000 + READ_MS - 1, Some(Ask::Compare(other)), None), UNMOVED);
        assert_eq!(nav.pressed(select, 5_000 + READ_MS, 5_000 + READ_MS, Some(Ask::Compare(other)), None).action, Some(Action::Compare(other, true)));
        nav.tick(8_000, None, None);
        nav.tick(8_100, Some(Ask::Compare(other)), None);
        assert_eq!(nav.pressed(select, 8_100 + READ_MS - 1, 8_100 + READ_MS - 1, Some(Ask::Compare(other)), None), UNMOVED);
        // Since the digits came, not since the glass was last drawn.
        let mut nav = compared();
        nav.tick(1_400, Some(COMPARE), None);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None), yes);
        // And since they were on the glass: a ring keeps the face up over a comparison, and the
        // press after the one that stops it finds digits just drawn.
        let mut nav = Nav::new();
        nav.tick(1_000, Some(COMPARE), None);
        nav.pressed(short(LogicalButton::Up), 1_500, 1_500, Some(COMPARE), None);
        nav.tick(9_000, Some(COMPARE), None);
        assert!(nav.show(Page::Bluetooth, 9_000));
        nav.tick(9_000, Some(COMPARE), None);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS - 1, 9_000 + READ_MS - 1, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS, 9_000 + READ_MS, Some(COMPARE), None), yes);
    }

    /// A ring takes the face, and neither brings the rows back while an answered pairing is
    /// still under way nor keeps digits as read.
    #[test]
    fn a_ring_does_not_bring_the_rows_back_early() {
        let select = short(LogicalButton::Select);
        let mut nav = compared();
        nav.tick(5_000, Pairing::Waiting, None);
        nav.ring(0);
        assert_eq!(nav.page(), Page::Face);
        assert!(nav.show(Page::Bluetooth, 7_000));
        assert_eq!(nav.withheld(7_000), Some(Withheld::Finishing));
        assert_eq!(nav.pressed(select, 7_100, 7_100, Pairing::Waiting, None).action, None);
        nav.tick(8_000, Pairing::None, None);
        assert_eq!(nav.withheld(8_000 + SETTLE_MS - 1), Some(Withheld::Over));
        assert_eq!(nav.pressed(select, 8_000 + SETTLE_MS, 8_000 + SETTLE_MS, Pairing::None, None).action, Some(Action::ToggleBluetooth));
        // Digits the ring took off the glass: answered or lapsed under it, their pairing still
        // withholds the rows; still asked after it, they are read anew.
        let mut rung = compared();
        rung.ring(0);
        assert!(!rung.comparing());
        assert_eq!(rung.withheld(1_000), Some(Withheld::Finishing));
        assert!(rung.show(Page::Bluetooth, 9_000));
        rung.tick(9_000, Some(COMPARE), None);
        assert!(rung.comparing());
        assert_eq!(rung.pressed(select, 9_000 + READ_MS - 1, 9_000 + READ_MS - 1, Some(COMPARE), None).action, None);
    }

    /// The light is held from the pass that draws a comparison's digits until one sees them
    /// gone, or a press does.
    #[test]
    fn a_comparison_is_showing_from_its_digits_drawn_until_it_goes() {
        let select = short(LogicalButton::Select);
        let mut nav = Nav::new();
        nav.tick(1_000, Some(COMPARE), None);
        assert!(!nav.comparing(), "its page is not up");
        nav.show(Page::Bluetooth, 1_000);
        nav.pressed(select, 1_000, 1_000, Some(COMPARE), None);
        assert!(!nav.comparing(), "not drawn yet");
        nav.tick(1_000, Some(COMPARE), None);
        assert!(nav.comparing());
        nav.pressed(Press { button: LogicalButton::Select, long: true }, 2_000, 2_000, Some(COMPARE), None);
        nav.pressed(select, 3_000, 3_000, Some(COMPARE), None);
        nav.tick(4_000, Some(Ask::Compare(SixDigits::from_low_digits(2))), None);
        assert!(nav.comparing());
        for after in [None, Some(PASSKEY)] {
            let (mut ticked, mut pressed) = (nav, nav);
            ticked.tick(5_000, after, None);
            pressed.pressed(short(LogicalButton::Up), 5_000, 5_000, after, None);
            assert!(!ticked.comparing() && !pressed.comparing(), "{after:?}");
        }
        let mut passkey = Nav::new();
        passkey.show(Page::Bluetooth, 0);
        passkey.tick(1_000, Some(PASSKEY), None);
        assert!(!passkey.comparing());
    }

    /// The display sleeps until the deadline read after its pass, with no tick between: a tick
    /// leaves none due, or a pass woken by one would be woken by it again.
    #[test]
    fn a_tick_leaves_no_deadline_due() {
        let asks = [Pairing::None, Pairing::Waiting, Pairing::Asking(PASSKEY), Pairing::Asking(COMPARE)];
        for page in every_page() {
            for (first, second, third) in asks.into_iter().flat_map(|a| asks.into_iter().flat_map(move |b| asks.into_iter().map(move |c| (a, b, c)))) {
                for pressed in [false, true] {
                    for dt in [0, 1, SETTLE_MS - 1, SETTLE_MS, GLANCE_MS - 1, GLANCE_MS, FINISH_MS - 1, FINISH_MS, WORK_MS] {
                        let mut nav = Nav::new();
                        nav.show(page, 0);
                        nav.tick(1_000, first, None);
                        if pressed {
                            nav.pressed(short(LogicalButton::Select), 1_500, 1_500, first, None);
                        }
                        nav.tick(2_000, second, None);
                        for now in [2_000 + dt, 2_000 + dt + SETTLE_MS] {
                            nav.tick(now, third, None);
                            assert!(nav.deadline_ms(third.ask(), None).is_none_or(|due| due > now), "{page:?} {first:?} {second:?} {third:?} {pressed} {dt}");
                            nav.show(Page::Bluetooth, now);
                            nav.tick(now, third, None);
                            assert!(nav.deadline_ms(third.ask(), None).is_none_or(|due| due > now), "{page:?} {first:?} {second:?} {third:?} {pressed} {dt} shown");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn select_during_passkey_entry_leaves_the_radio_alone() {
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Select), Some(PASSKEY)), None);
    }

    #[test]
    fn only_a_row_keeps_a_sensor_and_only_the_rower() {
        for recording in Kind::ALL.map(Some).into_iter().chain([None]) {
            assert_eq!(Target::Rower.kept_by(recording), recording == Some(Kind::Rowing), "{recording:?}");
            assert!(!Target::HeartRate.kept_by(recording), "{recording:?}");
        }
    }

    #[test]
    fn a_ring_is_seen_before_a_pairing() {
        for pairing in [PASSKEY, COMPARE] {
            for notice in [false, true] {
                assert_eq!(held(Some(pairing), false, notice), Some(Page::Bluetooth));
                assert_eq!(held(Some(pairing), true, notice), None);
            }
        }
        assert_eq!(held(None, false, false), None);
        assert_eq!(held(None, true, false), None);
    }

    #[test]
    fn a_workout_s_notice_waits_for_a_ring_and_a_pairing() {
        assert_eq!(held(None, true, true), None);
        let mut nav = Nav::new();
        for (at, pairing, ringing, page) in [
            (1_000, Some(COMPARE), false, Page::Bluetooth),
            (2_000, Some(COMPARE), true, Page::Bluetooth),
            (3_000, None, true, Page::Bluetooth),
            (4_000, None, false, Page::Workout),
        ] {
            if let Some(up) = held(pairing, ringing, true) {
                nav.show(up, at);
            }
            assert_eq!(nav.page(), page, "{at}");
        }
    }

    #[test]
    fn a_page_shown_restarts_the_wait() {
        let mut nav = Nav::new();
        assert!(nav.show(Page::Bluetooth, 2_000));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Bluetooth, Some(2_000 + BROUGHT_MS)));
        assert!(!nav.show(Page::Bluetooth, 3_000));
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + BROUGHT_MS));
    }

    /// Glanced at, a page goes in seconds; worked at, in minutes, long enough to watch a strap's
    /// search; the face never; the Bluetooth page not while a pairing's digits wait.
    #[test]
    fn each_page_waits_as_long_as_it_is_used() {
        for pairing in [None, Some(PASSKEY), Some(COMPARE)] {
            assert_eq!(Page::Face.wait_ms(pairing, None), None);
            for page in [Page::Alarms, Page::Battery] {
                assert_eq!(page.wait_ms(pairing, None), Some(GLANCE_MS), "{page:?}");
            }
            for page in [Page::Utilities, Page::Settings, Page::System, Page::About, Page::SportPicker] {
                assert_eq!(page.wait_ms(pairing, None), Some(LIST_MS), "{page:?}");
            }
            for page in [Page::Sensor, Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::Workout, Page::AlarmEditor] {
                assert_eq!(page.wait_ms(pairing, None), Some(WORK_MS), "{page:?}");
            }
        }
        assert_eq!(Page::Bluetooth.wait_ms(None, None), Some(LIST_MS));
        assert_eq!(Page::Bluetooth.wait_ms(Some(PASSKEY), None), None);
        assert_eq!(Page::Bluetooth.wait_ms(Some(COMPARE), None), None);
    }

    /// A pairing's digits keep the Bluetooth page up however long they wait; once they go, the
    /// page's usual wait runs from the last time it was shown or pressed.
    #[test]
    fn the_bluetooth_page_stays_through_a_pairing_then_waits_as_usual() {
        for pairing in [PASSKEY, COMPARE] {
            let mut nav = Nav::new();
            assert!(nav.show(Page::Bluetooth, 1_000));
            assert_eq!(nav.deadline_ms(Some(pairing), None), None);
            assert_eq!(nav.tick(u64::MAX, Some(pairing), None), None);
            assert_eq!(nav.page(), Page::Bluetooth);
            // Held up while the digits wait, the page is shown again on each pass.
            assert!(!nav.show(Page::Bluetooth, 50_000));
            assert_eq!(nav.tick(50_000 + BROUGHT_MS - 1, None, None), None);
            // A comparison nobody pressed at takes its page with it.
            let due = if pairing == COMPARE { 50_000 + BROUGHT_MS - 1 + SETTLE_MS } else { 50_000 + BROUGHT_MS };
            assert_eq!(nav.tick(due - 1, None, None), None);
            assert_eq!(nav.tick(due, None, None), Some(Page::Bluetooth));
        }
    }

    #[test]
    fn a_page_times_out_to_the_face_and_a_press_restarts_the_wait() {
        let mut nav = Nav::new();
        assert_eq!(nav.deadline_ms(None, None), None);
        assert!(nav.press(short(LogicalButton::Up), 1_000, None));
        assert_eq!(nav.deadline_ms(None, None), Some(1_000 + LIST_MS));
        assert_eq!(nav.tick(1_000 + LIST_MS - 1, None, None), None);
        assert!(nav.press(short(LogicalButton::Down), 5_000, None));
        assert_eq!(nav.tick(1_000 + LIST_MS, None, None), None);
        assert_eq!(nav.page(), Page::Utilities);
        assert_eq!(nav.tick(5_000 + LIST_MS, None, None), Some(Page::Utilities));
        assert_eq!(nav.page(), Page::Face);
        assert_eq!(nav.deadline_ms(None, None), None);
        assert_eq!(nav.tick(u64::MAX, None, None), None);
    }

    /// The sensor page outlasts a glance and goes once its own wait has passed; a press restarts it.
    #[test]
    fn the_sensor_page_waits_minutes_and_a_press_restarts_the_wait() {
        let mut nav = Nav::new();
        nav.take(Page::Sensor, 0);
        assert_eq!(nav.tick(GLANCE_MS, None, None), None);
        assert!(!nav.press(Press { button: LogicalButton::Down, long: true }, 60_000, None));
        assert_eq!(nav.tick(WORK_MS, None, None), None);
        assert_eq!(nav.tick(60_000 + WORK_MS, None, None), Some(Page::Sensor));
    }

    /// A recording keeps the workout page up, and only that page; once it ends, however long
    /// after the last press, what it came to has the page's usual wait.
    #[test]
    fn the_workout_page_stays_while_recording() {
        for page in every_page().filter(|p| !p.records()) {
            assert_eq!(page.wait_ms(None, Some(Kind::Cardio)), page.wait_ms(None, None), "{page:?}");
        }
        let mut nav = Nav::new();
        nav.take(Page::Workout, 1_000);
        assert_eq!(nav.deadline_ms(None, Some(Kind::Cardio)), None);
        assert_eq!(nav.tick(u64::MAX, None, Some(Kind::Cardio)), None);
        let ends = 5 * WORK_MS;
        assert_eq!((nav.at(ends, None, None), nav.deadline_ms(None, None)), (Page::Workout, None));
        assert_eq!(nav.tick(ends, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(ends + WORK_MS));
        assert_eq!(nav.tick(ends + WORK_MS - 1, None, None), None);
        assert_eq!(nav.tick(ends + WORK_MS, None, None), Some(Page::Workout));
    }

    #[test]
    fn the_face_never_times_out_and_the_deadline_saturates() {
        let mut nav = Nav::new();
        assert!(!nav.press(short(LogicalButton::Back), 0, None));
        assert_eq!(nav.tick(u64::MAX, None, None), None);
        nav.press(short(LogicalButton::Up), u64::MAX - 1, None);
        assert_eq!(nav.deadline_ms(None, None), Some(u64::MAX));
        assert_eq!(nav.tick(u64::MAX, None, None), Some(Page::Utilities));
    }

    #[test]
    fn a_setting_of_two_choices_changes_in_its_row() {
        let mut nav = Nav::new();
        nav.take(Page::Display, 0);
        let mut tuning = Tuning::SUPPLIED;
        let select = Press { button: LogicalButton::Select, long: false };
        for setting in Setting::LOOK {
            let row = Item::Setting(Scope::Every, setting);
            assert_eq!(nav.rows().map(|(rows, at)| rows[at]), Some(row));
            for to in [1, 0].into_iter().filter(|_| setting.switches()) {
                let pressed = nav.pressed(select, 0, 0, None, None);
                assert_eq!((nav.page(), pressed.action), (Page::Display, Some(Action::Tune(Change::Set(Scope::Every, setting, to)))));
                tuning.apply(Change::Set(Scope::Every, setting, to));
                nav.tuned(tuning, false);
            }
            nav.pressed(Press { button: LogicalButton::Down, long: false }, 0, 0, None, None);
        }
        assert!(Setting::ALL.into_iter().filter(|s| s.switches()).eq([Setting::AutoLap, Setting::Ground, Setting::Colours, Setting::Text]));
    }

    /// The buttons whose press is given as they go down.
    fn quick(nav: &Nav, pairing: Option<Ask>) -> Vec<LogicalButton> {
        LogicalButton::ALL.into_iter().filter(|&b| nav.at_once(b, 0, pairing, None, |_| None)).collect()
    }

    fn on(page: Page) -> Nav {
        let mut nav = Nav::new();
        nav.take(page, 0);
        nav
    }

    /// Select waits on the face, whose hold opens the last sport, on the Bluetooth page, whose hold
    /// opens pairing, and wherever it changes something.
    #[test]
    fn a_press_that_only_moves_is_given_as_the_button_goes_down() {
        use LogicalButton::{Back, Down, Select, Up};
        let every = |mut quick: Vec<LogicalButton>| {
            quick.sort_by_key(|b| b.name());
            quick == [Back, Down, Select, Up]
        };
        for page in [Page::Utilities, Page::Settings, Page::Display, Page::SportPicker, Page::Alarms, Page::Sensor] {
            assert!(every(quick(&on(page), None)), "{page:?}");
        }
        for page in [Page::Face, Page::Bluetooth, Page::System, Page::Edit(Scope::Every, Setting::Face), Page::Picker(Target::HeartRate)] {
            let quick = quick(&on(page), None);
            assert!(!quick.contains(&Select) && [Back, Down, Up].iter().all(|b| quick.contains(b)), "{page:?}: {quick:?}");
        }
        assert_eq!(quick(&on(Page::Bluetooth), Some(COMPARE)), []);
        // A held Select opens the workout too.
        assert!(on(Page::Face).at_once(Select, 0, None, Some(Kind::Squash), |_| None));
    }
}
