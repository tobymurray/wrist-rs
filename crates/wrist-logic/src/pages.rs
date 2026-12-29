//! Which page is on the glass, and where each press moves it.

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

/// A debounced press: short on release, long once held past a short press
/// ([`crate::buttons`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub button: LogicalButton,
    pub long: bool,
}

/// The pages, in the order Down visits them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// The date, the time and the charge.
    #[default]
    Face,
    Alarms,
    /// The charge and what the watch runs on.
    Battery,
    /// The radio, its pairing prompt, and the switch.
    Bluetooth,
    /// The sensor the radio reads, such as a heart-rate strap: its reading or what it is doing.
    Sensor,
    /// A workout: starting one of the sport chosen, or the one being recorded ([`Nav::workout_sport`]).
    Workout,
    /// How the watch is worn and the receiver's band, and the presses that change them.
    System,
    /// The version and the build ID.
    About,
    /// Choosing a sensor of `Target`'s kind: opened from its page ([`Target::page`]), not on the
    /// way of Up and Down.
    Picker(Target),
    /// Choosing a sport to record: from the face's Select, not on the way of Up and Down.
    SportPicker,
    /// Setting the alarms ([`crate::alarm_editor`]): from the alarms page's Select, not on the way
    /// of Up and Down.
    AlarmEditor,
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
    /// The page the picker for this target is opened from and leaves for.
    #[must_use]
    pub const fn page(self) -> Page {
        match self {
            Self::HeartRate => Page::Sensor,
            Self::Rower => Page::Workout,
        }
    }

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

impl Page {
    pub const ALL: [Self; 7] = [Self::Face, Self::Alarms, Self::Battery, Self::Bluetooth, Self::Sensor, Self::System, Self::About];
    /// An image without Bluetooth's.
    pub const WITHOUT_BLUETOOTH: [Self; 5] = [Self::Face, Self::Alarms, Self::Battery, Self::System, Self::About];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Face => "face",
            Self::Battery => "battery",
            Self::Bluetooth => "bluetooth",
            Self::Sensor => "sensor",
            Self::Workout => "workout",
            Self::System => "system",
            Self::About => "about",
            Self::Picker(_) => "picker",
            Self::SportPicker => "sports",
            Self::Alarms => "alarms",
            Self::AlarmEditor => "alarm-editor",
        }
    }

    /// The page on Up and Down's way an image needs for this one: the sensor page for those that
    /// use its strap, the alarms page for its editor.
    #[must_use]
    pub const fn needs(self) -> Self {
        match self {
            Self::Picker(_) | Self::SportPicker | Self::Workout => Self::Sensor,
            Self::AlarmEditor => Self::Alarms,
            page => page,
        }
    }

    /// The page as a number, for comparing pages in a const fn; every picker is one page here.
    const fn code(self) -> u8 {
        match self {
            Self::Face => 0,
            Self::Battery => 1,
            Self::Bluetooth => 2,
            Self::Sensor => 3,
            Self::Workout => 4,
            Self::System => 5,
            Self::About => 6,
            Self::Picker(_) => 7,
            Self::SportPicker => 8,
            Self::Alarms => 9,
            Self::AlarmEditor => 10,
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
    /// Leave the picker, choosing nothing.
    LeavePicker,
    /// Wear the watch the next way ([`crate::wear::WearOrientation::next`]).
    NextWear,
    /// Track the other band ([`crate::gnss::Band::other`]).
    OtherBand,
}

/// The action `press` takes on `page` while `pairing`, if any, the workout page is for `sport`
/// ([`Nav::workout_sport`]) and the watch has the GPS `receiver` or not.
#[must_use]
pub const fn action(page: Page, press: Press, pairing: Option<Ask>, sport: Kind, receiver: bool) -> Option<Action> {
    match (page, press.button, press.long, pairing) {
        (Page::Workout, LogicalButton::Back, true, _) if sport.records_rower() => Some(Action::OpenPicker(Target::Rower)),
        (Page::Bluetooth, LogicalButton::Select, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, true)),
        (Page::Bluetooth, LogicalButton::Back, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, false)),
        (Page::Bluetooth, LogicalButton::Select, false, None) => Some(Action::ToggleBluetooth),
        (Page::Bluetooth, LogicalButton::Select, true, None) => Some(Action::TogglePairing),
        (Page::Sensor, LogicalButton::Select, false, _) => Some(Action::OpenPicker(Target::HeartRate)),
        (Page::Picker(_), LogicalButton::Up, false, _) => Some(Action::Move(-1)),
        (Page::Picker(_), LogicalButton::Down, false, _) => Some(Action::Move(1)),
        (Page::Picker(_), LogicalButton::Select, false, _) => Some(Action::Pick),
        (Page::Picker(_), LogicalButton::Back, false, _) => Some(Action::LeavePicker),
        (Page::System, LogicalButton::Select, false, _) => Some(Action::NextWear),
        (Page::System, LogicalButton::Select, true, _) if receiver => Some(Action::OtherBand),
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

/// The page a waiting `pairing` holds up: none while an alarm rings, so the ring's face is seen
/// and the first press stops it.
#[must_use]
pub const fn held(pairing: Option<Ask>, ringing: bool) -> Option<Page> {
    match (pairing, ringing) {
        (Some(_), false) => Some(Page::Bluetooth),
        _ => None,
    }
}

/// How long a page glanced at stays without a press.
pub const GLANCE_MS: u64 = 10_000;
/// How long a page worked at stays without a press, outlasting a strap search watched from it
/// (`wrist_ble::policy::peripheral::GIVE_UP`).
pub const WORK_MS: u64 = 600_000;
const _: () = assert!(GLANCE_MS < WORK_MS);

impl Page {
    /// How long this page stays without a press while `pairing` waits and a workout is
    /// `recording` or not, `None` for as long as it likes: the face always, the Bluetooth page
    /// through a pairing's digits and a workout page through a recording.
    #[must_use]
    pub const fn wait_ms(self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match (self, pairing) {
            (Self::Face, _) | (Self::Bluetooth, Some(_)) => None,
            (Self::Alarms | Self::Battery | Self::Bluetooth | Self::System | Self::About | Self::SportPicker, _) => Some(GLANCE_MS),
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

/// How long after a compared pairing ends Select on the Bluetooth page is not yet the radio's
/// switch: a press meant for the pairing may still be on the way.
pub const SETTLE_MS: u64 = 2_000;

/// The longest a pairing whose comparison has gone is waited for: the core gives no step of one
/// longer, so past it the core's word is stale and the switch comes back.
pub const FINISH_MS: u64 = NUMERIC_DEADLINE.0 as u64 + NUMERIC_BACKSTOP.0 as u64;

/// Why the Bluetooth page's switch is withheld ([`Nav::withheld`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withheld {
    /// A compared pairing is still under way: the other device has yet to finish it.
    Finishing,
    /// It ended less than [`SETTLE_MS`] ago.
    Over,
}

/// How long a comparison's digits are on the glass before a Select made then is their yes: it
/// covers a press already on its way when they appeared, however long it is held.
pub const READ_MS: u64 = 500;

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

/// What a press came to ([`Nav::pressed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pressed {
    /// The page whose wait had passed, left for the face before the press was applied.
    pub left: Option<Page>,
    /// The page or the sport picker's cursor changed.
    pub moved: bool,
    pub action: Option<Action>,
}

/// Where the wearer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nav {
    page: Page,
    /// When the last press arrived, in the image's milliseconds.
    pressed_at_ms: u64,
    /// The image's pages, in the order Down visits them, the face first.
    pages: &'static [Page],
    sport: Kind,
    comparison: Comparison,
    /// The watch brought the page up ([`Nav::show`]) and no press has come since.
    unpressed: bool,
}

impl Default for Nav {
    fn default() -> Self {
        Self::new()
    }
}

impl Nav {
    /// On the face, among the pages of an image without Bluetooth.
    #[must_use]
    pub const fn new() -> Self {
        Self::with(&Page::WITHOUT_BLUETOOTH)
    }

    /// On the face, among `pages`.
    #[must_use]
    pub const fn with(pages: &'static [Page]) -> Self {
        Self { page: Page::Face, pressed_at_ms: 0, pages, sport: Kind::ALL[0], comparison: Comparison::None, unpressed: false }
    }

    /// Back on the face at once, as for an alarm's ring. A compared pairing is still remembered:
    /// the ring does not bring the switch back early. Its digits are off the glass, to be read
    /// anew if they are drawn again.
    #[must_use]
    pub const fn to_face(self) -> Self {
        let comparison = match self.comparison {
            Comparison::Asking(slot, _, since) => Comparison::Answered(slot, since),
            kept => kept,
        };
        Self { comparison, ..Self::with(self.pages) }
    }

    #[must_use]
    pub const fn page(&self) -> Page {
        self.page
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

    /// The page `press` leads to from `page` while `recording` that kind, if any: Select on the
    /// face goes to the recording rather than the sport picker.
    #[must_use]
    pub const fn next(&self, page: Page, press: Press, recording: Option<Kind>) -> Page {
        if let Some(Action::OpenPicker(target)) = action(page, press, None, self.workout_sport(recording), false) {
            return Page::Picker(target);
        }
        if press.long {
            return page;
        }
        match (page, press.button) {
            // The picker's Select leaves only once a row is taken ([`Nav::show`]).
            (Page::Picker(_), LogicalButton::Up | LogicalButton::Down | LogicalButton::Select) => return page,
            (Page::Picker(target), LogicalButton::Back) => return target.page(),
            (Page::Face | Page::SportPicker, LogicalButton::Select) if self.has(Page::SportPicker) => {
                return match (recording, page) {
                    (None, Page::Face) => Page::SportPicker,
                    _ => Page::Workout,
                };
            }
            (Page::SportPicker, LogicalButton::Up | LogicalButton::Down) => return Page::SportPicker,
            (Page::Alarms, LogicalButton::Select) => return Page::AlarmEditor,
            _ => {}
        }
        match press.button {
            LogicalButton::Down => self.step(page, 1),
            LogicalButton::Up => self.step(page, self.pages.len() - 1),
            LogicalButton::Back => Page::Face,
            LogicalButton::Select => page,
        }
    }

    /// `by` pages on from `page`, wrapping; the face for a page off Up and Down's way.
    const fn step(&self, page: Page, by: usize) -> Page {
        match self.index(page) {
            Some(i) => self.pages[(i + by) % self.pages.len()],
            None => Page::Face,
        }
    }

    const fn index(&self, page: Page) -> Option<usize> {
        let mut i = 0;
        while i < self.pages.len() {
            if self.pages[i].code() == page.code() {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// This image can show `page`.
    const fn has(&self, page: Page) -> bool {
        self.index(page.needs()).is_some()
    }

    /// Apply `press`, made at `made_ms` and given at `now_ms`, while `pairings` wait and a workout
    /// is `recording` or not. A page whose wait has passed is left first, so the press goes to
    /// the face. A comparison takes a yes only from a press made once its digits had been on the
    /// glass for [`READ_MS`], however long it was then held, and one whose pairing is not yet
    /// over and settled leaves the radio's switch and the pairing window alone ([`Nav::withheld`]).
    /// The band changes only on a watch with the GPS `receiver`.
    pub fn pressed(&mut self, press: Press, made_ms: u64, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>, receiver: bool) -> Pressed {
        let pairings = pairings.into();
        self.gone(now_ms, pairings);
        let pairing = pairings.ask();
        let before = (self.page, self.sport);
        let left = self.time_out(now_ms, pairing, recording);
        let action = match action(self.page, press, pairing, self.workout_sport(recording), receiver) {
            // Short or held, a Select there may still be meant for the digits.
            Some(_) if self.page == Page::Bluetooth && press.button == LogicalButton::Select && pairing.is_none() && self.withheld(now_ms).is_some() => None,
            Some(Action::Compare(digits, true)) if !self.read(digits, made_ms) => None,
            action => action,
        };
        self.press(press, now_ms, recording);
        Pressed { left, moved: (self.page, self.sport) != before, action }
    }

    /// Apply `press` at `now_ms` while `recording` that kind, if any, restarting the timeout; true
    /// when the page or the sport picker's cursor changed.
    fn press(&mut self, press: Press, now_ms: u64, recording: Option<Kind>) -> bool {
        self.pressed_at_ms = now_ms;
        self.unpressed = false;
        let before = (self.page, self.sport);
        if self.page == Page::SportPicker && !press.long {
            match press.button {
                LogicalButton::Up => self.sport = self.sport.previous(),
                LogicalButton::Down => self.sport = self.sport.next(),
                LogicalButton::Back | LogicalButton::Select => {}
            }
        }
        self.page = self.next(self.page, press, recording);
        (self.page, self.sport) != before
    }

    /// Bring up `page` as if pressed to at `now_ms`, if this image has it; true when the page
    /// changed.
    pub fn show(&mut self, page: Page, now_ms: u64) -> bool {
        if !self.has(page) {
            return false;
        }
        self.pressed_at_ms = now_ms;
        let before = self.page;
        self.page = page;
        if self.page != before {
            self.unpressed = true;
        }
        self.page != before
    }

    /// Whether `pairings` ask a comparison, which link's, which digits and since when, noted at
    /// `now_ms` by the pass that draws them ([`Nav::tick`]).
    fn see(&mut self, now_ms: u64, pairings: Pairings) {
        self.gone(now_ms, pairings);
        match (pairings.asked(), self.comparison) {
            // Its digits are on the glass only once its page is up.
            (Some((_, Ask::Compare(_))), _) if !matches!(self.page, Page::Bluetooth) => {}
            (Some((slot, Ask::Compare(digits))), Comparison::Asking(at, asked, _)) if (slot, digits) == (at, asked) => {}
            (Some((slot, Ask::Compare(digits))), _) => self.comparison = Comparison::Asking(slot, digits, now_ms),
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
            if matches!(self.page, Page::Bluetooth) {
                self.pressed_at_ms = now_ms;
            }
            self.comparison = Comparison::Gone(now_ms);
        }
    }

    /// Why Select on the Bluetooth page is not the radio's switch at `now_ms`, if it is not: the
    /// page draws none.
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

    /// A compared pairing ended less than [`SETTLE_MS`] before `now_ms`: the Bluetooth page shows no
    /// switch, and Select throws none.
    #[must_use]
    const fn settling(&self, now_ms: u64) -> bool {
        matches!(self.comparison, Comparison::Gone(at) if now_ms < at.saturating_add(SETTLE_MS))
    }

    /// When the page's wait ends while `pairing` waits and a workout is `recording` or not:
    /// `None` while the page stays ([`Page::wait_ms`]).
    const fn wait_ends_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match (self.page.wait_ms(pairing, recording), self.page, self.comparison) {
            // The page stays for the end of a pairing whose comparison was on it.
            (_, Page::Bluetooth, Comparison::Answered(..)) | (None, ..) => None,
            // Nobody pressed at the comparison that brought the page up: it goes as its switch
            // would come back, live to a press in the dark.
            (Some(_), Page::Bluetooth, Comparison::Gone(at)) if self.unpressed => Some(at.saturating_add(SETTLE_MS)),
            (Some(wait), ..) => Some(self.pressed_at_ms.saturating_add(wait)),
        }
    }

    /// When [`Nav::tick`] next has something to do, or the Bluetooth page its switch to draw
    /// again, while `pairing` waits and a workout is `recording` or not.
    #[must_use]
    pub fn deadline_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        let switch = match (self.page, self.comparison) {
            (Page::Bluetooth, Comparison::Gone(at)) => Some(at.saturating_add(SETTLE_MS)),
            (Page::Bluetooth, Comparison::Answered(_, since)) => Some(since.saturating_add(FINISH_MS)),
            _ => None,
        };
        self.wait_ends_ms(pairing, recording).into_iter().chain(switch).min()
    }

    /// The page up at `now_ms`: the face once this page's wait has passed.
    #[must_use]
    pub const fn at(&self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Page {
        match self.wait_ends_ms(pairing, recording) {
            Some(due) if now_ms >= due => Page::Face,
            _ => self.page,
        }
    }

    /// To the face once the page's wait has passed: the page left, if it was.
    fn time_out(&mut self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Option<Page> {
        let up = self.at(now_ms, pairing, recording);
        (up != self.page).then(|| core::mem::replace(&mut self.page, up))
    }

    /// Back to the face once the page's wait has passed, or from the sport picker to the workout
    /// page once `recording`: the page left, if it was.
    pub fn tick(&mut self, now_ms: u64, pairings: impl Into<Pairings>, recording: Option<Kind>) -> Option<Page> {
        let pairings = pairings.into();
        self.see(now_ms, pairings);
        let pairing = pairings.ask();
        if self.page == Page::SportPicker && recording.is_some() {
            self.pressed_at_ms = now_ms;
            return Some(core::mem::replace(&mut self.page, Page::Workout));
        }
        let left = self.time_out(now_ms, pairing, recording);
        // Forgotten only now: the page it brought up leaves by it.
        if matches!(self.comparison, Comparison::Gone(_)) && !self.settling(now_ms) {
            self.comparison = Comparison::None;
        }
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn every_short_press_from_every_page() {
        use LogicalButton::{Back, Down, Select, Up};
        use Page::{About, Alarms, Battery, Bluetooth, Face, Sensor, SportPicker, System};
        for (pages, table) in [
            (
                &Page::WITHOUT_BLUETOOTH[..],
                &[
                    (Face, Up, About),
                    (Face, Down, Alarms),
                    (Alarms, Up, Face),
                    (Alarms, Down, Battery),
                    (Battery, Up, Alarms),
                    (Battery, Down, System),
                    (System, Up, Battery),
                    (System, Down, About),
                    (About, Up, System),
                    (About, Down, Face),
                ][..],
            ),
            (
                &Page::ALL[..],
                &[
                    (Face, Up, About),
                    (Face, Down, Alarms),
                    (Alarms, Up, Face),
                    (Alarms, Down, Battery),
                    (Battery, Up, Alarms),
                    (Battery, Down, Bluetooth),
                    (Bluetooth, Up, Battery),
                    (Bluetooth, Down, Sensor),
                    (Sensor, Up, Bluetooth),
                    (Sensor, Down, System),
                    (System, Up, Sensor),
                    (System, Down, About),
                    (About, Up, System),
                    (About, Down, Face),
                ][..],
            ),
        ] {
            let nav = Nav { pages, ..Nav::new() };
            assert_eq!(table.len(), pages.len() * 2);
            for &(from, button, to) in table {
                assert_eq!(nav.next(from, short(button), None), to, "{from:?} + {button:?}");
            }
            for &from in pages {
                assert_eq!(nav.next(from, short(Back), None), Face);
                let selected = match from {
                    Sensor => Page::Picker(Target::HeartRate),
                    Alarms => Page::AlarmEditor,
                    Face if pages.contains(&Sensor) => SportPicker,
                    _ => from,
                };
                assert_eq!(nav.next(from, short(Select), None), selected, "{from:?}");
            }
        }
    }

    /// The pages off Up and Down's way.
    const OFF_THE_WAY: [Page; 5] = [Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::SportPicker, Page::Workout, Page::AlarmEditor];

    fn every_page() -> impl Iterator<Item = Page> {
        Page::ALL.into_iter().chain(OFF_THE_WAY)
    }

    /// Each page names itself, no two alike.
    #[test]
    fn every_page_has_its_own_name() {
        let names: std::collections::BTreeSet<_> = every_page().map(Page::name).collect();
        // Both pickers are the one picker page.
        assert_eq!(names.len(), Page::ALL.len() + OFF_THE_WAY.len() - 1);
        assert_eq!(Page::Picker(Target::Rower).name(), "picker");
        assert_eq!(Page::SportPicker.name(), "sports");
    }

    #[test]
    fn only_the_workout_page_records() {
        assert_eq!(every_page().filter(|p| p.records()).collect::<Vec<_>>(), [Page::Workout]);
        assert_eq!(Page::Workout.needs(), Page::Sensor);
        assert!(Page::ALL.iter().all(|p| !p.records() && p.needs() == *p));
    }

    #[test]
    fn the_sport_picker_opens_from_the_face_and_opens_a_sport() {
        use LogicalButton::{Back, Down, Select, Up};
        for sport in Kind::ALL {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.press(short(Select), 1_000, None));
            assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::SportPicker, Some(1_000 + GLANCE_MS)));
            while nav.sport() != sport {
                assert!(nav.press(short(Down), 2_000, None));
                assert_eq!(nav.page(), Page::SportPicker);
            }
            assert!(nav.press(short(Up), 2_000, None));
            assert_eq!(nav.sport(), sport.previous());
            assert!(nav.press(short(Down), 3_000, None));
            assert_eq!(nav.deadline_ms(None, None), Some(3_000 + GLANCE_MS));
            for button in LogicalButton::ALL {
                assert!(!nav.press(Press { button, long: true }, 3_000, None));
                assert_eq!(action(Page::SportPicker, short(button), None, Kind::Cardio, false), None);
            }
            assert!(nav.press(short(Select), 4_000, None));
            assert_eq!((nav.page(), nav.workout_sport(None)), (Page::Workout, sport));
            assert!(nav.press(short(Back), 5_000, None));
            assert!(nav.press(short(Select), 6_000, None));
            assert_eq!((nav.page(), nav.sport()), (Page::SportPicker, sport));
            assert!(nav.press(short(Back), 7_000, None));
            assert_eq!(nav.page(), Page::Face);
            assert!(nav.press(short(Select), 8_000, None));
            assert_eq!(nav.tick(8_000 + GLANCE_MS - 1, None, None), None);
            assert_eq!(nav.tick(8_000 + GLANCE_MS, None, None), Some(Page::SportPicker));
            assert_eq!(nav.page(), Page::Face);
        }
    }

    #[test]
    fn select_goes_to_the_recording_while_one_runs() {
        let select = short(LogicalButton::Select);
        for recording in Kind::ALL {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.press(select, 0, Some(recording)));
            assert_eq!((nav.page(), nav.workout_sport(Some(recording))), (Page::Workout, recording));
            for sport in Kind::ALL {
                assert_eq!(Nav { sport, ..nav }.workout_sport(Some(recording)), recording);
            }
        }
    }

    #[test]
    fn a_recording_begun_under_the_sport_picker_takes_its_place() {
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.press(short(LogicalButton::Select), 1_000, None));
        assert_eq!(nav.tick(2_000, None, None), None);
        assert_eq!(nav.tick(2_000, None, Some(Kind::Squash)), Some(Page::SportPicker));
        assert_eq!((nav.page(), nav.deadline_ms(None, Some(Kind::Squash))), (Page::Workout, None));
    }

    #[test]
    fn an_image_without_the_sensor_page_has_no_sports() {
        let mut nav = Nav::new();
        for recording in [None, Some(Kind::Squash)] {
            assert!(!nav.press(short(LogicalButton::Select), 0, recording));
            assert_eq!(nav.page(), Page::Face);
        }
        for page in OFF_THE_WAY.into_iter().filter(|p| p.needs() == Page::Sensor) {
            assert!(!nav.show(page, 0), "{page:?}");
        }
        assert!(nav.show(Page::AlarmEditor, 0), "the alarms need no Bluetooth");
    }

    #[test]
    fn the_alarm_editor_opens_from_the_alarms_page_and_goes_after_minutes() {
        let mut nav = Nav::new();
        assert!(nav.press(short(LogicalButton::Down), 0, None));
        assert_eq!(nav.page(), Page::Alarms);
        assert!(!nav.press(Press { button: LogicalButton::Select, long: true }, 1_000, None));
        assert!(nav.press(short(LogicalButton::Select), 2_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::AlarmEditor, Some(2_000 + WORK_MS)));
        assert_eq!(nav.to_face().page(), Page::Face, "a ring takes the glass from it");
    }

    #[test]
    fn up_and_down_from_the_workout_page_go_to_the_face() {
        let nav = Nav::with(&Page::ALL);
        for button in [LogicalButton::Up, LogicalButton::Down] {
            assert_eq!(nav.next(Page::Workout, short(button), None), Page::Face);
        }
    }

    /// Select on the sensor page opens the picker; there Up and Down move its cursor, Select takes a
    /// row and Back leaves for the sensor page; it waits as long as the sensor page.
    #[test]
    fn the_picker_opens_from_the_sensor_page_and_keeps_its_buttons() {
        use LogicalButton::{Back, Down, Select, Up};
        let mut nav = Nav::with(&Page::ALL);
        let picker = Page::Picker(Target::HeartRate);
        for (button, does) in [(Up, Action::Move(-1)), (Down, Action::Move(1)), (Select, Action::Pick), (Back, Action::LeavePicker)] {
            assert_eq!(action(picker, short(button), None, Kind::Cardio, false), Some(does));
            let to = if button == Back { Page::Sensor } else { picker };
            assert_eq!(nav.next(picker, short(button), None), to, "{button:?}");
        }
        assert_eq!(action(Page::Sensor, short(Select), None, Kind::Cardio, false), Some(Action::OpenPicker(Target::HeartRate)));
        assert_eq!(action(Page::Sensor, Press { button: Select, long: true }, None, Kind::Cardio, false), None);
        assert!(nav.show(Page::Sensor, 0));
        assert!(nav.press(short(Select), 1_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (picker, Some(1_000 + WORK_MS)));
        assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, None), None);
        assert_eq!(nav.tick(1_000 + WORK_MS, None, None), Some(picker));
        assert_eq!(nav.page(), Page::Face);
    }

    /// A long Back on the workout page for rowing, recording or not, opens the PM5 picker, whose
    /// Back returns to the workout page; for no other sport, and on no other page, does it.
    #[test]
    fn the_rower_picker_opens_from_the_rowing_workout_and_leaves_for_it() {
        let rower = Page::Picker(Target::Rower);
        let long_back = Press { button: LogicalButton::Back, long: true };
        for recording in [None, Some(Kind::Rowing)] {
            let mut nav = Nav::with(&Page::ALL);
            nav.sport = Kind::Rowing;
            assert!(nav.show(Page::Workout, 0));
            assert_eq!(action(Page::Workout, long_back, None, Kind::Rowing, false), Some(Action::OpenPicker(Target::Rower)));
            assert!(nav.press(long_back, 1_000, recording));
            assert_eq!((nav.page(), nav.deadline_ms(None, recording)), (rower, Some(1_000 + WORK_MS)));
            assert!(nav.press(short(LogicalButton::Back), 2_000, recording));
            assert_eq!(nav.page(), Page::Workout);
        }
        for sport in Kind::ALL.into_iter().filter(|&k| k != Kind::Rowing) {
            assert_eq!(action(Page::Workout, long_back, None, sport, false), None, "{sport:?}");
        }
        for page in every_page().filter(|&p| p != Page::Workout) {
            assert_eq!(action(page, long_back, None, Kind::Rowing, false), None, "{page:?}");
        }
        assert!(Nav::with(&Page::ALL).show(rower, 0), "shown when Select asks to connect");
        assert!(!Nav::new().show(rower, 0), "no picker without the sensor page");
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
    fn a_page_the_image_lacks_steps_to_the_face() {
        let nav = Nav::new();
        assert_eq!(nav.next(Page::Bluetooth, short(LogicalButton::Down), None), Page::Face);
        assert_eq!(nav.next(Page::Bluetooth, short(LogicalButton::Up), None), Page::Face);
        assert_eq!(nav.next(Page::Sensor, short(LogicalButton::Down), None), Page::Face);
    }

    #[test]
    fn long_presses_move_nothing() {
        let nav = Nav::with(&Page::ALL);
        for page in every_page() {
            for button in LogicalButton::ALL {
                for recording in [None, Some(Kind::Cardio)] {
                    assert_eq!(nav.next(page, Press { button, long: true }, recording), page);
                }
            }
        }
    }

    #[test]
    fn down_visits_every_page_and_comes_home() {
        for pages in [&Page::WITHOUT_BLUETOOTH[..], &Page::ALL[..]] {
            let mut nav = Nav::with(pages);
            let mut seen = std::collections::BTreeSet::new();
            for t in 0..pages.len() as u64 {
                seen.insert(nav.page().name());
                nav.press(short(LogicalButton::Down), t, None);
            }
            assert_eq!(seen.len(), pages.len());
            assert_eq!(nav.page(), Page::Face);
        }
    }

    #[test]
    fn select_on_the_bluetooth_page_switches_the_radio_opens_pairing_or_answers_the_comparison() {
        let select = short(LogicalButton::Select);
        let held = Press { button: LogicalButton::Select, long: true };
        let compare = Some(COMPARE);
        assert_eq!(action(Page::Bluetooth, select, None, Kind::Cardio, false), Some(Action::ToggleBluetooth));
        assert_eq!(action(Page::Bluetooth, held, None, Kind::Cardio, false), Some(Action::TogglePairing));
        assert_eq!(action(Page::Bluetooth, select, compare, Kind::Cardio, false), Some(Action::Compare(DIGITS, true)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), compare, Kind::Cardio, false), Some(Action::Compare(DIGITS, false)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), None, Kind::Cardio, false), None);
        for button in LogicalButton::ALL {
            assert_eq!(action(Page::Bluetooth, Press { button, long: true }, compare, Kind::Cardio, false), None);
        }
        for page in [Page::Face, Page::Battery, Page::About] {
            for pairing in [None, compare] {
                for button in LogicalButton::ALL {
                    assert_eq!(action(page, short(button), pairing, Kind::Cardio, false), None);
                }
                assert_eq!(action(page, held, pairing, Kind::Cardio, false), None);
            }
        }
        for button in [LogicalButton::Up, LogicalButton::Down] {
            assert_eq!(action(Page::Bluetooth, short(button), compare, Kind::Cardio, false), None);
        }
    }

    /// Select on the system page wears the watch the next way, a long one changes the band on a
    /// watch with the receiver, and either stays there; no other press acts.
    #[test]
    fn select_on_the_system_page_changes_the_wear_or_the_band_and_stays() {
        for pages in [&Page::WITHOUT_BLUETOOTH[..], &Page::ALL[..]] {
            for long in [false, true] {
                let mut nav = Nav::with(pages);
                assert!(nav.show(Page::System, 1_000));
                assert!(!nav.press(Press { button: LogicalButton::Select, long }, 2_000, None));
                assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::System, Some(2_000 + GLANCE_MS)));
            }
        }
        for (pairing, receiver) in [None, Some(COMPARE)].into_iter().flat_map(|p| [(p, false), (p, true)]) {
            assert_eq!(action(Page::System, short(LogicalButton::Select), pairing, Kind::Cardio, receiver), Some(Action::NextWear));
            let held = Press { button: LogicalButton::Select, long: true };
            assert_eq!(action(Page::System, held, pairing, Kind::Cardio, receiver), receiver.then_some(Action::OtherBand));
            for button in LogicalButton::ALL {
                if button != LogicalButton::Select {
                    assert_eq!(action(Page::System, Press { button, long: true }, pairing, Kind::Cardio, receiver), None);
                    assert_eq!(action(Page::System, short(button), pairing, Kind::Cardio, receiver), None);
                }
            }
        }
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::System, 1_000));
        let held = Press { button: LogicalButton::Select, long: true };
        for receiver in [false, true] {
            assert_eq!(nav.pressed(held, 2_000, 2_000, None, None, receiver).action, receiver.then_some(Action::OtherBand));
        }
    }

    /// A press as a page's wait ends finds the face, as one after the page had gone would.
    #[test]
    fn a_press_past_a_pages_wait_goes_to_the_face() {
        use LogicalButton::{Down, Select};
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Bluetooth, 1_000));
        let due = 1_000 + GLANCE_MS;
        assert_eq!((nav.at(due - 1, None, None), nav.at(due, None, None)), (Page::Bluetooth, Page::Face));
        assert_eq!(nav.at(due, Some(COMPARE), None), Page::Bluetooth);
        assert_eq!(nav.pressed(short(Select), due - 1, due - 1, None, None, false), Pressed { left: None, moved: false, action: Some(Action::ToggleBluetooth) });
        let due = due - 1 + GLANCE_MS;
        let mut late = nav;
        assert_eq!(late.pressed(short(Select), due, due, None, None, false), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!((late.page(), late.deadline_ms(None, None)), (Page::SportPicker, Some(due + GLANCE_MS)));
        let mut late = nav;
        assert_eq!(late.pressed(short(Down), due, due, None, None, false), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!(late.page(), Page::Alarms);
        let mut without = Nav::new();
        assert!(without.show(Page::System, 0));
        assert_eq!(without.pressed(short(Select), GLANCE_MS, GLANCE_MS, None, None, false), Pressed { left: Some(Page::System), moved: true, action: None });
        assert_eq!(without.page(), Page::Face);
        // A pairing's digits keep their page, and a recording its own, however late the press.
        assert_eq!(nav.pressed(short(Select), u64::MAX, u64::MAX, Some(COMPARE), None, false).left, None);
        assert!(nav.show(Page::Workout, 0));
        assert_eq!(nav.pressed(short(Select), u64::MAX, u64::MAX, None, Some(Kind::Cardio), false), Pressed { left: None, moved: false, action: None });
    }

    const UNMOVED: Pressed = Pressed { left: None, moved: false, action: None };
    const SWITCHED: Pressed = Pressed { action: Some(Action::ToggleBluetooth), ..UNMOVED };

    /// On the Bluetooth page, a comparison seen at 1 s.
    fn compared() -> Nav {
        let mut nav = Nav::with(&Page::ALL);
        nav.show(Page::Bluetooth, 0);
        assert_eq!(nav.tick(1_000, Some(COMPARE), None), None);
        assert!(!nav.settling(1_000));
        nav
    }

    /// As [`compared`], a press that answers nothing having come at 2 s.
    fn attended() -> Nav {
        let mut nav = compared();
        assert_eq!(nav.pressed(Press { button: LogicalButton::Select, long: true }, 2_000, 2_000, Some(COMPARE), None, false), UNMOVED);
        nav
    }

    /// The wearer's yes at `at` to the digits of [`compared`], and the pairing then waiting on
    /// the other device, as it does until that one finishes it.
    fn yes(nav: &mut Nav, at: u64) {
        assert_eq!(nav.pressed(short(LogicalButton::Select), at, at, Some(COMPARE), None, false).action, Some(Action::Compare(DIGITS, true)));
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
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None, false), UNMOVED);

        let mut nav = compared();
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None, false), UNMOVED);
    }

    /// A held Select meant for a comparison, landing late, opens no pairing window until that
    /// pairing has ended and settled.
    #[test]
    fn a_held_select_opens_no_pairing_until_a_compared_pairing_has_settled() {
        let held = Press { button: LogicalButton::Select, long: true };
        let mut nav = compared();
        yes(&mut nav, 2_000);
        assert_eq!(nav.pressed(held, 3_000, 3_000, Pairing::Waiting, None, false), UNMOVED);
        assert_eq!(nav.tick(4_000, None, None), None);
        assert_eq!(nav.pressed(held, 4_000, 4_000, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(held, 4_000 + SETTLE_MS - 1, 4_000 + SETTLE_MS - 1, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(held, 4_000 + SETTLE_MS, 4_000 + SETTLE_MS, None, None, false).action, Some(Action::TogglePairing));
    }

    /// Answered, a pairing is the other device's to finish, in seconds or most of a minute: the
    /// switch stays away, and the page up, until 2 s after it has, whoever sees that first.
    #[test]
    fn the_switch_waits_for_an_answered_pairing_to_end() {
        let select = short(LogicalButton::Select);
        for waiting in [Pairing::Waiting, Pairing::Asking(PASSKEY)] {
            for gap in [700, SETTLE_MS, 3_500, 25_000, FINISH_MS - 6] {
                let mut nav = compared();
                yes(&mut nav, 2_000);
                let ends = 2_005 + gap;
                assert_eq!(nav.deadline_ms(None, None), Some(2_005 + FINISH_MS));
                assert_eq!(nav.at(ends - 1, None, None), Page::Bluetooth);
                assert_eq!(nav.pressed(select, ends - 1, ends - 1, waiting, None, false), UNMOVED, "{gap}");
                assert_eq!(nav.tick(ends - 1, waiting, None), None);
                assert_eq!(nav.withheld(ends - 1), Some(Withheld::Finishing));
                let mut pressed = nav;
                assert_eq!(nav.tick(ends, None, None), None);
                assert_eq!(pressed.pressed(select, ends, ends, None, None, false), UNMOVED, "{gap}");
                for nav in [&mut nav, &mut pressed] {
                    assert_eq!((nav.withheld(ends), nav.withheld(ends + SETTLE_MS - 1)), (Some(Withheld::Over), Some(Withheld::Over)));
                    assert_eq!(nav.pressed(select, ends + 700, ends + 700, None, None, false), UNMOVED, "{gap}");
                    assert_eq!(nav.tick(ends + SETTLE_MS, None, None), None);
                    assert_eq!(nav.withheld(ends + SETTLE_MS), None);
                    assert_eq!(nav.pressed(select, ends + SETTLE_MS, ends + SETTLE_MS, None, None, false), SWITCHED, "{gap}");
                }
            }
        }
    }

    /// A core that never says the pairing ended does not keep the switch for ever.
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
        assert_eq!(pressed.pressed(select, stale, stale, Pairing::Waiting, None, false), UNMOVED);
        for nav in [&mut nav, &mut pressed] {
            assert_eq!((nav.withheld(stale), nav.deadline_ms(None, None)), (Some(Withheld::Over), Some(stale + SETTLE_MS)));
            assert_eq!(nav.tick(stale + SETTLE_MS, Pairing::Waiting, None), None);
            assert_eq!(nav.pressed(select, stale + SETTLE_MS, stale + SETTLE_MS, Pairing::Waiting, None, false), SWITCHED);
        }
    }

    /// Answered where nobody pressed, as from the console: the page waits for the pairing's end,
    /// says so, and goes.
    #[test]
    fn a_pairing_answered_elsewhere_keeps_its_page_until_it_ends() {
        let mut nav = compared();
        assert_eq!(nav.tick(2_000, Pairing::Waiting, None), None);
        assert_eq!(nav.tick(2_000 + 3 * GLANCE_MS, Pairing::Waiting, None), None);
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
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS, 3_000 + SETTLE_MS, None, None, false), SWITCHED);
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 3_000, 3_000, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS, 3_000 + SETTLE_MS, None, None, false), SWITCHED);
        // Asked again, the wait starts when that one goes.
        let mut nav = compared();
        nav.tick(3_000, None, None);
        nav.tick(4_000, Some(COMPARE), None);
        assert!(!nav.settling(4_000));
        yes(&mut nav, 4_000 + READ_MS);
        nav.tick(6_400, None, None);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS - 1, 6_400 + SETTLE_MS - 1, None, None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS, 6_400 + SETTLE_MS, None, None, false), SWITCHED);
    }

    /// Only the switch waits: the other buttons, and the other pages' Select, do as ever.
    #[test]
    fn a_comparison_just_gone_holds_up_only_the_switch() {
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Back] {
            let (mut settling, mut settled) = (compared(), Nav::with(&Page::ALL));
            settled.show(Page::Bluetooth, 0);
            assert_eq!(settling.pressed(short(button), 3_000, 3_000, None, None, false), settled.pressed(short(button), 3_000, 3_000, None, None, false));
            assert_eq!(settling.page(), settled.page());
        }
        let mut nav = compared();
        nav.tick(3_000, None, None);
        nav.show(Page::System, 3_000);
        assert_eq!(nav.pressed(short(LogicalButton::Select), 3_100, 3_100, None, None, false).action, Some(Action::NextWear));
    }

    /// The page is drawn again when its switch comes back, and no sooner than its own wait asks
    /// on any other page.
    #[test]
    fn the_switch_coming_back_is_a_deadline_on_the_bluetooth_page() {
        let mut nav = attended();
        assert_eq!(nav.deadline_ms(Some(COMPARE), None), None);
        nav.tick(3_000, None, None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.deadline_ms(Some(PASSKEY), None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS - 1, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS, None, None), None);
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Bluetooth, Some(3_000 + GLANCE_MS)));
        assert_eq!(nav.deadline_ms(Some(PASSKEY), None), None);

        // Gone long after the page was last shown.
        let mut late = attended();
        let gone = 1_000 + 30_000;
        assert_eq!(late.tick(gone, None, None), None);
        assert!(late.settling(gone));
        assert_eq!(late.deadline_ms(None, None), Some(gone + SETTLE_MS));
        assert_eq!(late.tick(gone + SETTLE_MS, None, None), None);
        assert_eq!(late.tick(gone + GLANCE_MS - 1, None, None), None);
        assert_eq!(late.tick(gone + GLANCE_MS, None, None), Some(Page::Bluetooth));
        let mut away = compared();
        away.show(Page::Battery, 2_000);
        away.tick(5_000, None, None);
        assert_eq!(away.deadline_ms(None, None), Some(2_000 + GLANCE_MS));
    }

    /// A comparison nobody pressed at, as an unanswered one on battery, takes its page with it:
    /// no switch is left live to a press in the dark on a page the wearer never went to.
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
        assert_eq!(late.pressed(select, gone + SETTLE_MS, gone + SETTLE_MS, None, None, false), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!(late.page(), Page::SportPicker);
        // A press while it says so is someone at the watch: the page waits as from any press.
        assert_eq!(there.pressed(select, gone + 500, gone + 500, None, None, false), UNMOVED);
        assert_eq!(there.tick(gone + SETTLE_MS, None, None), None);
        assert_eq!(there.pressed(select, gone + SETTLE_MS, gone + SETTLE_MS, None, None, false), SWITCHED);
        assert_eq!(there.deadline_ms(None, None), Some(gone + SETTLE_MS + GLANCE_MS));
        // So is its answer.
        let mut nav = compared();
        yes(&mut nav, 1_000 + READ_MS);
        assert_eq!(nav.tick(3_500, None, None), None);
        assert_eq!(nav.tick(3_500 + GLANCE_MS - 1, None, None), None);
        assert_eq!(nav.tick(3_500 + GLANCE_MS, None, None), Some(Page::Bluetooth));
        // A page the wearer pressed to is theirs, whatever comes and goes on it.
        let mut nav = Nav::with(&Page::ALL);
        nav.pressed(short(LogicalButton::Down), 100, 100, None, None, false);
        nav.pressed(short(LogicalButton::Down), 200, 200, None, None, false);
        nav.pressed(short(LogicalButton::Down), 300, 300, None, None, false);
        assert!(!nav.show(Page::Bluetooth, 1_000));
        nav.tick(1_000, Some(COMPARE), None);
        assert_eq!(nav.tick(3_000, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + SETTLE_MS));
        assert_eq!(nav.tick(3_000 + SETTLE_MS, None, None), None);
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + GLANCE_MS));
    }

    /// A comparison that comes under a press, as one starting while a workout is: Select is not
    /// "it matches" until the digits have been on the glass a moment, though Back is "no match"
    /// at once.
    #[test]
    fn select_is_not_the_answer_to_digits_that_have_just_come() {
        let (select, back) = (short(LogicalButton::Select), short(LogicalButton::Back));
        let yes = Pressed { action: Some(Action::Compare(DIGITS, true)), ..UNMOVED };
        let no = Pressed { left: None, moved: true, action: Some(Action::Compare(DIGITS, false)) };
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 1_000, 1_000, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS - 1, 1_000 + READ_MS - 1, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None, false), yes);
        assert_eq!(compared().pressed(back, 1_000, 1_000, Some(COMPARE), None, false), no);
        // From when the press was made: one already down as they came is no yes however late
        // it is let go.
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 900, 1_300 + READ_MS, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS - 1, 1_400 + READ_MS, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_500 + READ_MS, Some(COMPARE), None, false), yes);
        // Asked but not yet drawn, however long: a press is no pass of the display.
        let mut nav = Nav::with(&Page::ALL);
        nav.show(Page::Bluetooth, 0);
        assert_eq!(nav.pressed(select, 500, 500, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 500 + READ_MS, 500 + READ_MS, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(back, 600 + READ_MS, 600 + READ_MS, Some(COMPARE), None, false), no);
        // Other digits are another comparison, as is one asked again.
        let other = SixDigits::from_low_digits(2);
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 5_000, 5_000, Some(Ask::Compare(other)), None, false), UNMOVED);
        nav.tick(5_000, Some(Ask::Compare(other)), None);
        assert_eq!(nav.pressed(select, 5_000 + READ_MS - 1, 5_000 + READ_MS - 1, Some(Ask::Compare(other)), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 5_000 + READ_MS, 5_000 + READ_MS, Some(Ask::Compare(other)), None, false).action, Some(Action::Compare(other, true)));
        nav.tick(8_000, None, None);
        nav.tick(8_100, Some(Ask::Compare(other)), None);
        assert_eq!(nav.pressed(select, 8_100 + READ_MS - 1, 8_100 + READ_MS - 1, Some(Ask::Compare(other)), None, false), UNMOVED);
        // Since the digits came, not since the glass was last drawn.
        let mut nav = compared();
        nav.tick(1_400, Some(COMPARE), None);
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None, false), yes);
        // And since they were on the glass: a ring keeps the face up over a comparison, and the
        // press after the one that stops it finds digits just drawn.
        let mut nav = Nav::with(&Page::ALL);
        nav.tick(1_000, Some(COMPARE), None);
        nav.pressed(short(LogicalButton::Up), 1_500, 1_500, Some(COMPARE), None, false);
        nav.tick(9_000, Some(COMPARE), None);
        assert!(nav.show(Page::Bluetooth, 9_000));
        nav.tick(9_000, Some(COMPARE), None);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS - 1, 9_000 + READ_MS - 1, Some(COMPARE), None, false), UNMOVED);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS, 9_000 + READ_MS, Some(COMPARE), None, false), yes);
    }

    /// A ring takes the face, and neither brings the switch back while an answered pairing is
    /// still under way nor keeps digits as read.
    #[test]
    fn a_ring_does_not_bring_the_switch_back_early() {
        let select = short(LogicalButton::Select);
        let mut nav = compared();
        nav.tick(5_000, Pairing::Waiting, None);
        let mut nav = nav.to_face();
        assert_eq!(nav.page(), Page::Face);
        assert!(nav.show(Page::Bluetooth, 7_000));
        assert_eq!(nav.withheld(7_000), Some(Withheld::Finishing));
        assert_eq!(nav.pressed(select, 7_100, 7_100, Pairing::Waiting, None, false).action, None);
        nav.tick(8_000, Pairing::None, None);
        assert_eq!(nav.withheld(8_000 + SETTLE_MS - 1), Some(Withheld::Over));
        assert_eq!(nav.pressed(select, 8_000 + SETTLE_MS, 8_000 + SETTLE_MS, Pairing::None, None, false).action, Some(Action::ToggleBluetooth));
        // Digits the ring took off the glass: answered or lapsed under it, their pairing still
        // withholds the switch; still asked after it, they are read anew.
        let mut rung = compared().to_face();
        assert!(!rung.comparing());
        assert_eq!(rung.withheld(1_000), Some(Withheld::Finishing));
        assert!(rung.show(Page::Bluetooth, 9_000));
        rung.tick(9_000, Some(COMPARE), None);
        assert!(rung.comparing());
        assert_eq!(rung.pressed(select, 9_000 + READ_MS - 1, 9_000 + READ_MS - 1, Some(COMPARE), None, false).action, None);
    }

    /// The light is held from the pass that draws a comparison's digits until one sees them
    /// gone, or a press does.
    #[test]
    fn a_comparison_is_showing_from_its_digits_drawn_until_it_goes() {
        let select = short(LogicalButton::Select);
        let mut nav = Nav::with(&Page::ALL);
        nav.tick(1_000, Some(COMPARE), None);
        assert!(!nav.comparing(), "its page is not up");
        nav.show(Page::Bluetooth, 1_000);
        nav.pressed(select, 1_000, 1_000, Some(COMPARE), None, false);
        assert!(!nav.comparing(), "not drawn yet");
        nav.tick(1_000, Some(COMPARE), None);
        assert!(nav.comparing());
        nav.pressed(Press { button: LogicalButton::Select, long: true }, 2_000, 2_000, Some(COMPARE), None, false);
        nav.pressed(select, 3_000, 3_000, Some(COMPARE), None, false);
        nav.tick(4_000, Some(Ask::Compare(SixDigits::from_low_digits(2))), None);
        assert!(nav.comparing());
        for after in [None, Some(PASSKEY)] {
            let (mut ticked, mut pressed) = (nav, nav);
            ticked.tick(5_000, after, None);
            pressed.pressed(short(LogicalButton::Up), 5_000, 5_000, after, None, false);
            assert!(!ticked.comparing() && !pressed.comparing(), "{after:?}");
        }
        let mut passkey = Nav::with(&Page::ALL);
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
                        let mut nav = Nav::with(&Page::ALL);
                        nav.show(page, 0);
                        nav.tick(1_000, first, None);
                        if pressed {
                            nav.pressed(short(LogicalButton::Select), 1_500, 1_500, first, None, false);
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
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Select), Some(PASSKEY), Kind::Cardio, false), None);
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
            assert_eq!(held(Some(pairing), false), Some(Page::Bluetooth));
            assert_eq!(held(Some(pairing), true), None);
        }
        assert_eq!(held(None, false), None);
        assert_eq!(held(None, true), None);
    }

    #[test]
    fn a_page_shown_restarts_the_wait_and_one_the_image_lacks_is_not_shown() {
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Bluetooth, 2_000));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Bluetooth, Some(2_000 + GLANCE_MS)));
        assert!(!nav.show(Page::Bluetooth, 3_000));
        assert_eq!(nav.deadline_ms(None, None), Some(3_000 + GLANCE_MS));
        let mut without = Nav::new();
        assert!(!without.show(Page::Bluetooth, 2_000));
        assert_eq!((without.page(), without.deadline_ms(None, None)), (Page::Face, None));
    }

    /// Glanced at, a page goes in seconds; worked at, in minutes, long enough to watch a strap's
    /// search; the face never; the Bluetooth page not while a pairing's digits wait.
    #[test]
    fn each_page_waits_as_long_as_it_is_used() {
        for pairing in [None, Some(PASSKEY), Some(COMPARE)] {
            assert_eq!(Page::Face.wait_ms(pairing, None), None);
            for page in [Page::Alarms, Page::Battery, Page::System, Page::About, Page::SportPicker] {
                assert_eq!(page.wait_ms(pairing, None), Some(GLANCE_MS), "{page:?}");
            }
            for page in [Page::Sensor, Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::Workout, Page::AlarmEditor] {
                assert_eq!(page.wait_ms(pairing, None), Some(WORK_MS), "{page:?}");
            }
        }
        assert_eq!(Page::Bluetooth.wait_ms(None, None), Some(GLANCE_MS));
        assert_eq!(Page::Bluetooth.wait_ms(Some(PASSKEY), None), None);
        assert_eq!(Page::Bluetooth.wait_ms(Some(COMPARE), None), None);
    }

    /// A pairing's digits keep the Bluetooth page up however long they wait; once they go, the
    /// page's usual wait runs from the last time it was shown or pressed.
    #[test]
    fn the_bluetooth_page_stays_through_a_pairing_then_waits_as_usual() {
        for pairing in [PASSKEY, COMPARE] {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.show(Page::Bluetooth, 1_000));
            assert_eq!(nav.deadline_ms(Some(pairing), None), None);
            assert_eq!(nav.tick(u64::MAX, Some(pairing), None), None);
            assert_eq!(nav.page(), Page::Bluetooth);
            // Held up while the digits wait, the page is shown again on each pass.
            assert!(!nav.show(Page::Bluetooth, 50_000));
            assert_eq!(nav.tick(50_000 + GLANCE_MS - 1, None, None), None);
            // A comparison nobody pressed at takes its page with it.
            let due = if pairing == COMPARE { 50_000 + GLANCE_MS - 1 + SETTLE_MS } else { 50_000 + GLANCE_MS };
            assert_eq!(nav.tick(due - 1, None, None), None);
            assert_eq!(nav.tick(due, None, None), Some(Page::Bluetooth));
        }
    }

    #[test]
    fn a_page_times_out_to_the_face_and_a_press_restarts_the_wait() {
        let mut nav = Nav::new();
        assert_eq!(nav.deadline_ms(None, None), None);
        assert!(nav.press(short(LogicalButton::Up), 1_000, None));
        assert_eq!(nav.deadline_ms(None, None), Some(1_000 + GLANCE_MS));
        assert_eq!(nav.tick(1_000 + GLANCE_MS - 1, None, None), None);
        assert!(!nav.press(short(LogicalButton::Select), 5_000, None));
        assert_eq!(nav.tick(1_000 + GLANCE_MS, None, None), None);
        assert_eq!(nav.page(), Page::About);
        assert_eq!(nav.tick(5_000 + GLANCE_MS, None, None), Some(Page::About));
        assert_eq!(nav.page(), Page::Face);
        assert_eq!(nav.deadline_ms(None, None), None);
        assert_eq!(nav.tick(u64::MAX, None, None), None);
    }

    /// The sensor page outlasts a glance and goes once its own wait has passed; a press restarts it.
    #[test]
    fn the_sensor_page_waits_minutes_and_a_press_restarts_the_wait() {
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Sensor, 0));
        assert_eq!(nav.tick(GLANCE_MS, None, None), None);
        assert!(!nav.press(Press { button: LogicalButton::Down, long: true }, 60_000, None));
        assert_eq!(nav.tick(WORK_MS, None, None), None);
        assert_eq!(nav.tick(60_000 + WORK_MS, None, None), Some(Page::Sensor));
    }

    /// A recording keeps the workout page up, and only that page; once it ends the page's usual
    /// wait runs from the last press.
    #[test]
    fn the_workout_page_stays_while_recording() {
        for page in every_page().filter(|p| !p.records()) {
            assert_eq!(page.wait_ms(None, Some(Kind::Cardio)), page.wait_ms(None, None), "{page:?}");
        }
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Workout, 1_000));
        assert_eq!(nav.deadline_ms(None, Some(Kind::Cardio)), None);
        assert_eq!(nav.tick(u64::MAX, None, Some(Kind::Cardio)), None);
        assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, None), None);
        assert_eq!(nav.tick(1_000 + WORK_MS, None, None), Some(Page::Workout));
        assert!(!Nav::new().show(Page::Workout, 0), "not in an image without Bluetooth");
    }

    #[test]
    fn the_face_never_times_out_and_the_deadline_saturates() {
        let mut nav = Nav::new();
        assert!(!nav.press(short(LogicalButton::Back), 0, None));
        assert_eq!(nav.tick(u64::MAX, None, None), None);
        nav.press(short(LogicalButton::Up), u64::MAX - 1, None);
        assert_eq!(nav.deadline_ms(None, None), Some(u64::MAX));
        assert_eq!(nav.tick(u64::MAX, None, None), Some(Page::About));
    }
}
