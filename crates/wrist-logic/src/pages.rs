//! Which page is on the glass, and where each press moves it.

use wrist_ble::policy::phone::Ask;
use wrist_ble::policy::goals::Want;
use wrist_ble::policy::profile::{CONCEPT2, HEART_RATE};
use wrist_ble::{PeerAddr, SixDigits};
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
    /// The charge, the cell's voltage and the input.
    Battery,
    /// The radio, its pairing prompt, and the switch.
    Bluetooth,
    /// The sensor the radio reads, such as a heart-rate strap: its reading or what it is doing.
    Sensor,
    /// A workout: starting one of the sport chosen, or the one being recorded ([`Nav::workout_sport`]).
    Workout,
    /// How the watch is worn, and the button that changes it.
    System,
    /// The version and the build ID.
    About,
    /// Choosing a sensor of `Target`'s kind: opened from its page ([`Target::page`]), not on the
    /// way of Up and Down.
    Picker(Target),
    /// Choosing a sport to record: from the face's Select, not on the way of Up and Down.
    SportPicker,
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

    /// Whether an advertiser named `name`, advertising these services, is this target's sensor.
    pub fn advertised<'a>(self, name: Option<&[u8]>, mut uuids16: impl Iterator<Item = u16>, uuids128: impl Iterator<Item = &'a [u8; 16]>) -> bool {
        match self {
            Self::HeartRate => uuids16.any(|u| u == wrist_ble::profiles::heart_rate::SERVICE),
            Self::Rower => wrist_ble::profiles::concept2::advertised(name, uuids128.copied()),
        }
    }
}

impl Page {
    pub const ALL: [Self; 6] = [Self::Face, Self::Battery, Self::Bluetooth, Self::Sensor, Self::System, Self::About];
    /// An image without Bluetooth's.
    pub const WITHOUT_BLUETOOTH: [Self; 4] = [Self::Face, Self::Battery, Self::System, Self::About];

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
        }
    }

    /// The page on Up and Down's way an image needs for this one: the sensor page for those that
    /// use its strap.
    #[must_use]
    pub const fn needs(self) -> Self {
        match self {
            Self::Picker(_) | Self::SportPicker | Self::Workout => Self::Sensor,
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
}

/// The action `press` takes on `page` while `pairing`, if any, and the workout page is for `sport`
/// ([`Nav::workout_sport`]).
#[must_use]
pub const fn action(page: Page, press: Press, pairing: Option<Ask>, sport: Kind) -> Option<Action> {
    match (page, press.button, press.long, pairing) {
        (Page::Workout, LogicalButton::Back, true, _) if sport.records_rower() => Some(Action::OpenPicker(Target::Rower)),
        (Page::Bluetooth, LogicalButton::Select, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, true)),
        (Page::Bluetooth, LogicalButton::Back, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, false)),
        (Page::Bluetooth, LogicalButton::Select, false, None) => Some(Action::ToggleBluetooth),
        (Page::Sensor, LogicalButton::Select, false, _) => Some(Action::OpenPicker(Target::HeartRate)),
        (Page::Picker(_), LogicalButton::Up, false, _) => Some(Action::Move(-1)),
        (Page::Picker(_), LogicalButton::Down, false, _) => Some(Action::Move(1)),
        (Page::Picker(_), LogicalButton::Select, false, _) => Some(Action::Pick),
        (Page::Picker(_), LogicalButton::Back, false, _) => Some(Action::LeavePicker),
        (Page::System, LogicalButton::Select, false, _) => Some(Action::NextWear),
        _ => None,
    }
}

/// The latest pairing key the watch and a central disagree about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyNotice<A> {
    None,
    /// A central refused for a key the watch no longer has, and how many times in a row.
    OldKey(A, u32),
    /// A central that lost its key for the watch and failed to pair again.
    LostBond,
}

impl<A: Copy + PartialEq> KeyNotice<A> {
    pub fn refused(&mut self, address: A) {
        let tries = match *self {
            Self::OldKey(a, n) if a == address => n.saturating_add(1),
            _ => 1,
        };
        *self = Self::OldKey(address, tries);
    }

    pub fn lost_bond(&mut self) {
        *self = Self::LostBond;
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
            (Self::Battery | Self::Bluetooth | Self::System | Self::About | Self::SportPicker, _) => Some(GLANCE_MS),
            (page, _) if page.records() && recording.is_some() => None,
            _ => Some(WORK_MS),
        }
    }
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
        Self { page: Page::Face, pressed_at_ms: 0, pages, sport: Kind::ALL[0] }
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
        if let Some(Action::OpenPicker(target)) = action(page, press, None, self.workout_sport(recording)) {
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

    /// Apply `press` at `now_ms` while `recording` that kind, if any, restarting the timeout; true
    /// when the page or the sport picker's cursor changed.
    pub fn press(&mut self, press: Press, now_ms: u64, recording: Option<Kind>) -> bool {
        self.pressed_at_ms = now_ms;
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
        self.page != before
    }

    /// When [`Nav::tick`] next has something to do while `pairing` waits and a workout is
    /// `recording` or not: `None` while the page stays ([`Page::wait_ms`]).
    #[must_use]
    pub const fn deadline_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match self.page.wait_ms(pairing, recording) {
            Some(wait) => Some(self.pressed_at_ms.saturating_add(wait)),
            None => None,
        }
    }

    /// Back to the face once the page's wait has passed, or from the sport picker to the workout
    /// page once `recording`: the page left, if it was.
    pub fn tick(&mut self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Option<Page> {
        if self.page == Page::SportPicker && recording.is_some() {
            self.pressed_at_ms = now_ms;
            return Some(core::mem::replace(&mut self.page, Page::Workout));
        }
        match self.deadline_ms(pairing, recording) {
            Some(due) if now_ms >= due => Some(core::mem::replace(&mut self.page, Page::Face)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGITS: SixDigits = SixDigits::from_low_digits(1);
    const COMPARE: Ask = Ask::Compare(DIGITS);
    const PASSKEY: Ask = Ask::Passkey(DIGITS);

    const fn short(button: LogicalButton) -> Press {
        Press { button, long: false }
    }

    #[test]
    fn an_old_key_is_counted_per_central_until_a_pairing_or_the_radio_off() {
        let (a, b) = ([1, 2, 3, 4, 5, 6], [6, 5, 4, 3, 2, 1]);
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
    fn the_latest_key_notice_replaces_the_one_before() {
        let a = [1, 2, 3, 4, 5, 6];
        let mut key = KeyNotice::None;
        key.lost_bond();
        assert!(key.shown());
        key.refused(a);
        assert_eq!(key, KeyNotice::OldKey(a, 1));
        key.lost_bond();
        assert_eq!(key, KeyNotice::LostBond);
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
        use Page::{About, Battery, Bluetooth, Face, Sensor, SportPicker, System};
        for (pages, table) in [
            (
                &Page::WITHOUT_BLUETOOTH[..],
                &[
                    (Face, Up, About),
                    (Face, Down, Battery),
                    (Battery, Up, Face),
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
                    (Face, Down, Battery),
                    (Battery, Up, Face),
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
                    Face if pages.contains(&Sensor) => SportPicker,
                    _ => from,
                };
                assert_eq!(nav.next(from, short(Select), None), selected, "{from:?}");
            }
        }
    }

    /// The pages off Up and Down's way.
    const OFF_THE_WAY: [Page; 4] = [Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::SportPicker, Page::Workout];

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
                assert_eq!(action(Page::SportPicker, short(button), None, Kind::Cardio), None);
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
        for page in OFF_THE_WAY {
            assert!(!nav.show(page, 0), "{page:?}");
        }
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
            assert_eq!(action(picker, short(button), None, Kind::Cardio), Some(does));
            let to = if button == Back { Page::Sensor } else { picker };
            assert_eq!(nav.next(picker, short(button), None), to, "{button:?}");
        }
        assert_eq!(action(Page::Sensor, short(Select), None, Kind::Cardio), Some(Action::OpenPicker(Target::HeartRate)));
        assert_eq!(action(Page::Sensor, Press { button: Select, long: true }, None, Kind::Cardio), None);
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
            assert_eq!(action(Page::Workout, long_back, None, Kind::Rowing), Some(Action::OpenPicker(Target::Rower)));
            assert!(nav.press(long_back, 1_000, recording));
            assert_eq!((nav.page(), nav.deadline_ms(None, recording)), (rower, Some(1_000 + WORK_MS)));
            assert!(nav.press(short(LogicalButton::Back), 2_000, recording));
            assert_eq!(nav.page(), Page::Workout);
        }
        for sport in Kind::ALL.into_iter().filter(|&k| k != Kind::Rowing) {
            assert_eq!(action(Page::Workout, long_back, None, sport), None, "{sport:?}");
        }
        for page in every_page().filter(|&p| p != Page::Workout) {
            assert_eq!(action(page, long_back, None, Kind::Rowing), None, "{page:?}");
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
    fn select_on_the_bluetooth_page_switches_the_radio_or_answers_the_comparison() {
        let select = short(LogicalButton::Select);
        let held = Press { button: LogicalButton::Select, long: true };
        let compare = Some(COMPARE);
        assert_eq!(action(Page::Bluetooth, select, None, Kind::Cardio), Some(Action::ToggleBluetooth));
        assert_eq!(action(Page::Bluetooth, held, None, Kind::Cardio), None);
        assert_eq!(action(Page::Bluetooth, select, compare, Kind::Cardio), Some(Action::Compare(DIGITS, true)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), compare, Kind::Cardio), Some(Action::Compare(DIGITS, false)));
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Back), None, Kind::Cardio), None);
        for button in LogicalButton::ALL {
            assert_eq!(action(Page::Bluetooth, Press { button, long: true }, compare, Kind::Cardio), None);
        }
        for page in [Page::Face, Page::Battery, Page::About] {
            for pairing in [None, compare] {
                for button in LogicalButton::ALL {
                    assert_eq!(action(page, short(button), pairing, Kind::Cardio), None);
                }
                assert_eq!(action(page, held, pairing, Kind::Cardio), None);
            }
        }
        for button in [LogicalButton::Up, LogicalButton::Down] {
            assert_eq!(action(Page::Bluetooth, short(button), compare, Kind::Cardio), None);
        }
    }

    /// Select on the system page wears the watch the next way and stays there; no other press acts.
    #[test]
    fn select_on_the_system_page_changes_the_wear_and_stays() {
        for pages in [&Page::WITHOUT_BLUETOOTH[..], &Page::ALL[..]] {
            let mut nav = Nav::with(pages);
            assert!(nav.show(Page::System, 1_000));
            assert!(!nav.press(short(LogicalButton::Select), 2_000, None));
            assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::System, Some(2_000 + GLANCE_MS)));
        }
        for pairing in [None, Some(COMPARE)] {
            assert_eq!(action(Page::System, short(LogicalButton::Select), pairing, Kind::Cardio), Some(Action::NextWear));
            for button in LogicalButton::ALL {
                assert_eq!(action(Page::System, Press { button, long: true }, pairing, Kind::Cardio), None);
                if button != LogicalButton::Select {
                    assert_eq!(action(Page::System, short(button), pairing, Kind::Cardio), None);
                }
            }
        }
    }

    #[test]
    fn select_during_passkey_entry_leaves_the_radio_alone() {
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Select), Some(PASSKEY), Kind::Cardio), None);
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
            for page in [Page::Battery, Page::System, Page::About, Page::SportPicker] {
                assert_eq!(page.wait_ms(pairing, None), Some(GLANCE_MS), "{page:?}");
            }
            for page in [Page::Sensor, Page::Picker(Target::HeartRate), Page::Picker(Target::Rower), Page::Workout] {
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
            assert_eq!(nav.tick(50_000 + GLANCE_MS, None, None), Some(Page::Bluetooth));
        }
    }

    #[test]
    fn a_page_times_out_to_the_face_and_a_press_restarts_the_wait() {
        let mut nav = Nav::new();
        assert_eq!(nav.deadline_ms(None, None), None);
        assert!(nav.press(short(LogicalButton::Down), 1_000, None));
        assert_eq!(nav.deadline_ms(None, None), Some(1_000 + GLANCE_MS));
        assert_eq!(nav.tick(1_000 + GLANCE_MS - 1, None, None), None);
        assert!(!nav.press(short(LogicalButton::Select), 5_000, None));
        assert_eq!(nav.tick(1_000 + GLANCE_MS, None, None), None);
        assert_eq!(nav.page(), Page::Battery);
        assert_eq!(nav.tick(5_000 + GLANCE_MS, None, None), Some(Page::Battery));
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
