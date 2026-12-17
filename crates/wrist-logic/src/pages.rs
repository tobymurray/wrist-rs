//! Which page is on the glass, and where each press moves it.

use wrist_ble::policy::phone::Ask;
use wrist_ble::SixDigits;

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
    /// A cardio workout: starting one, or the one being recorded.
    Workout,
    /// The workout page for a game of squash: its recording is squash's.
    Squash,
    /// The workout page for volleyball.
    Volleyball,
    /// How the watch is worn, and the button that changes it.
    System,
    /// The version and the build ID.
    About,
    /// Choosing the sensor: from the sensor page's Select, not on the way of Up and Down.
    Picker,
    /// Choosing a sport to record: from the face's Select, not on the way of Up and Down.
    SportPicker,
}

/// The kind a workout page starts when there is no active recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingPage {
    Cardio,
    Squash,
    Volleyball,
}

impl RecordingPage {
    /// Every sport, in the order the sport picker lists them.
    pub const ALL: [Self; 3] = [Self::Cardio, Self::Squash, Self::Volleyball];

    /// The workout page that records this kind.
    #[must_use]
    pub const fn page(self) -> Page {
        match self {
            Self::Cardio => Page::Workout,
            Self::Squash => Page::Squash,
            Self::Volleyball => Page::Volleyball,
        }
    }
}

/// Rows the sport picker shows: the sport under the cursor in the middle, its neighbours around it.
pub const SPORT_ROWS: usize = 3;

/// The sport picker's cursor: it wraps, so the middle row always has neighbours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SportCursor {
    at: usize,
}

impl SportCursor {
    /// On `sport`.
    #[must_use]
    pub fn on(sport: RecordingPage) -> Self {
        Self { at: RecordingPage::ALL.iter().position(|&s| s == sport).unwrap_or(0) }
    }

    #[must_use]
    pub const fn sport(self) -> RecordingPage {
        RecordingPage::ALL[self.at]
    }

    #[must_use]
    pub const fn next(self) -> Self {
        Self { at: (self.at + 1) % RecordingPage::ALL.len() }
    }

    #[must_use]
    pub const fn previous(self) -> Self {
        Self { at: (self.at + RecordingPage::ALL.len() - 1) % RecordingPage::ALL.len() }
    }

    /// The rows top to bottom, the sport under the cursor in the middle; a neighbour left out where
    /// it would repeat a sport already shown.
    #[must_use]
    pub const fn rows(self) -> [Option<RecordingPage>; SPORT_ROWS] {
        let n = RecordingPage::ALL.len();
        let above = if n > 2 { Some(self.previous().sport()) } else { None };
        let below = if n > 1 { Some(self.next().sport()) } else { None };
        [above, Some(self.sport()), below]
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
            Self::Squash => "squash",
            Self::Volleyball => "volleyball",
            Self::System => "system",
            Self::About => "about",
            Self::Picker => "picker",
            Self::SportPicker => "sports",
        }
    }

    /// The page on Up and Down's way an image needs for this one: the sensor page for those that
    /// use its strap.
    #[must_use]
    pub const fn needs(self) -> Self {
        match self {
            Self::Picker | Self::SportPicker | Self::Workout | Self::Squash | Self::Volleyball => Self::Sensor,
            page => page,
        }
    }

    /// The kind this page starts, if it has workout controls.
    #[must_use]
    pub const fn recording_kind(self) -> Option<RecordingPage> {
        match self {
            Self::Workout => Some(RecordingPage::Cardio),
            Self::Squash => Some(RecordingPage::Squash),
            Self::Volleyball => Some(RecordingPage::Volleyball),
            Self::Face | Self::Battery | Self::Bluetooth | Self::Sensor | Self::System | Self::About | Self::Picker | Self::SportPicker => None,
        }
    }

    /// A workout page: one that starts, laps and stops a recording.
    #[must_use]
    pub const fn records(self) -> bool {
        self.recording_kind().is_some()
    }
}

/// What a press on a page does beyond moving between pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Turn the radio on, or off.
    ToggleBluetooth,
    /// Answer the comparison of these digits: the phone shows the same, or not.
    Compare(SixDigits, bool),
    /// Open the picker, its scan starting.
    OpenPicker,
    /// The picker's cursor this many rows on.
    Move(i8),
    /// Take the row under the picker's cursor.
    Pick,
    /// Leave the picker, choosing nothing.
    LeavePicker,
    /// Wear the watch the next way ([`crate::wear::WearOrientation::next`]).
    NextWear,
}

/// The action `press` takes on `page` while `pairing`, if any.
#[must_use]
pub const fn action(page: Page, press: Press, pairing: Option<Ask>) -> Option<Action> {
    match (page, press.button, press.long, pairing) {
        (Page::Bluetooth, LogicalButton::Select, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, true)),
        (Page::Bluetooth, LogicalButton::Back, false, Some(Ask::Compare(value))) => Some(Action::Compare(value, false)),
        (Page::Bluetooth, LogicalButton::Select, false, None) => Some(Action::ToggleBluetooth),
        (Page::Sensor, LogicalButton::Select, false, _) => Some(Action::OpenPicker),
        (Page::Picker, LogicalButton::Up, false, _) => Some(Action::Move(-1)),
        (Page::Picker, LogicalButton::Down, false, _) => Some(Action::Move(1)),
        (Page::Picker, LogicalButton::Select, false, _) => Some(Action::Pick),
        (Page::Picker, LogicalButton::Back, false, _) => Some(Action::LeavePicker),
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
/// How long a page worked at stays without a press: the sensor, sensor picker and workout pages,
/// outlasting a strap search watched from them (`wrist_ble::policy::peripheral::GIVE_UP`).
pub const WORK_MS: u64 = 600_000;
const _: () = assert!(GLANCE_MS < WORK_MS);

impl Page {
    /// How long this page stays without a press while `pairing` waits and a workout is
    /// `recording` or not, `None` for as long as it likes: the face always, the Bluetooth page
    /// through a pairing's digits and a workout page through a recording.
    #[must_use]
    pub const fn wait_ms(self, pairing: Option<Ask>, recording: bool) -> Option<u64> {
        match (self, pairing) {
            (Self::Face, _) | (Self::Bluetooth, Some(_)) => None,
            (Self::Battery | Self::Bluetooth | Self::System | Self::About | Self::SportPicker, _) => Some(GLANCE_MS),
            (page, _) if page.records() && recording => None,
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
    sport: SportCursor,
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
        Self { page: Page::Face, pressed_at_ms: 0, pages, sport: SportCursor { at: 0 } }
    }

    #[must_use]
    pub const fn page(&self) -> Page {
        self.page
    }

    #[must_use]
    pub const fn sport(&self) -> SportCursor {
        self.sport
    }

    /// The page `press` leads to from `page` while `recording` that kind, if any: Select on the
    /// face or the sport picker goes to the recording's page whatever the cursor says.
    #[must_use]
    pub const fn next(&self, page: Page, press: Press, recording: Option<RecordingPage>) -> Page {
        if press.long {
            return page;
        }
        match (page, press.button) {
            // The picker's Select leaves only once a row is taken ([`Nav::show`]).
            (Page::Sensor, LogicalButton::Select) | (Page::Picker, LogicalButton::Up | LogicalButton::Down | LogicalButton::Select) => return Page::Picker,
            (Page::Picker, LogicalButton::Back) => return Page::Sensor,
            (Page::Face | Page::SportPicker, LogicalButton::Select) if self.has(Page::SportPicker) => {
                return match (recording, page) {
                    (Some(kind), _) => kind.page(),
                    (None, Page::Face) => Page::SportPicker,
                    (None, _) => self.sport.sport().page(),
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
            if self.pages[i] as u8 == page as u8 {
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

    /// Apply `press` at `now_ms` while `recording` that kind, if any; true when the page or the
    /// sport picker's cursor changed. Every press restarts the timeout.
    pub fn press(&mut self, press: Press, now_ms: u64, recording: Option<RecordingPage>) -> bool {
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
    pub const fn deadline_ms(&self, pairing: Option<Ask>, recording: bool) -> Option<u64> {
        match self.page.wait_ms(pairing, recording) {
            Some(wait) => Some(self.pressed_at_ms.saturating_add(wait)),
            None => None,
        }
    }

    /// Back to the face once the page's wait has passed: the page left, if it was.
    pub fn tick(&mut self, now_ms: u64, pairing: Option<Ask>, recording: bool) -> Option<Page> {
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
                    Sensor => Page::Picker,
                    Face if pages.contains(&Sensor) => SportPicker,
                    _ => from,
                };
                assert_eq!(nav.next(from, short(Select), None), selected, "{from:?}");
            }
        }
    }

    /// The pages off Up and Down's way.
    const OFF_THE_WAY: [Page; 5] = [Page::Picker, Page::SportPicker, Page::Workout, Page::Squash, Page::Volleyball];

    fn every_page() -> impl Iterator<Item = Page> {
        Page::ALL.into_iter().chain(OFF_THE_WAY)
    }

    /// Each page names itself, no two alike.
    #[test]
    fn every_page_has_its_own_name() {
        let names: std::collections::BTreeSet<_> = every_page().map(Page::name).collect();
        assert_eq!(names.len(), Page::ALL.len() + OFF_THE_WAY.len());
        assert_eq!(Page::Picker.name(), "picker");
        assert_eq!(Page::SportPicker.name(), "sports");
    }

    /// Each sport's page records that sport, and only the sport pages record.
    #[test]
    fn each_sport_has_its_own_workout_page() {
        for sport in RecordingPage::ALL {
            assert_eq!(sport.page().recording_kind(), Some(sport), "{sport:?}");
            assert_eq!(sport.page().needs(), Page::Sensor);
        }
        assert_eq!(every_page().filter(|p| p.records()).count(), RecordingPage::ALL.len());
        assert!(Page::ALL.iter().all(|p| !p.records() && p.needs() == *p));
    }

    /// Down walks every sport and comes back to the first, Up undoes it, and the rows always show
    /// the sport under the cursor in the middle between its neighbours.
    #[test]
    fn the_sport_cursor_wraps_with_its_neighbours_around_it() {
        let first = SportCursor::default();
        let mut cursor = first;
        let mut seen = Vec::new();
        for _ in RecordingPage::ALL {
            seen.push(cursor.sport());
            assert_eq!(cursor.next().previous(), cursor);
            assert_eq!(cursor.rows(), [Some(cursor.previous().sport()), Some(cursor.sport()), Some(cursor.next().sport())]);
            cursor = cursor.next();
        }
        assert_eq!(seen, RecordingPage::ALL);
        assert!(RecordingPage::ALL.iter().all(|&s| SportCursor::on(s).sport() == s));
        assert_eq!(cursor, first);
        assert_eq!(first.previous().sport(), RecordingPage::ALL[RecordingPage::ALL.len() - 1]);
    }

    /// Select on the face opens the sport picker; there Up and Down move its cursor and stay, Select
    /// opens the sport's workout page and Back goes home; it goes in a glance's time, and the
    /// cursor is where it was left when it opens again.
    #[test]
    fn the_sport_picker_opens_from_the_face_and_opens_a_sport() {
        use LogicalButton::{Back, Down, Select, Up};
        for sport in RecordingPage::ALL {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.press(short(Select), 1_000, None));
            assert_eq!((nav.page(), nav.deadline_ms(None, false)), (Page::SportPicker, Some(1_000 + GLANCE_MS)));
            while nav.sport().sport() != sport {
                assert!(nav.press(short(Down), 2_000, None));
                assert_eq!(nav.page(), Page::SportPicker);
            }
            assert!(nav.press(short(Up), 2_000, None));
            assert!(nav.press(short(Down), 3_000, None));
            assert_eq!(nav.deadline_ms(None, false), Some(3_000 + GLANCE_MS));
            for button in LogicalButton::ALL {
                assert!(!nav.press(Press { button, long: true }, 3_000, None));
                assert_eq!(action(Page::SportPicker, short(button), None), None);
            }
            assert!(nav.press(short(Select), 4_000, None));
            assert_eq!((nav.page(), nav.sport().sport()), (sport.page(), sport));
            assert!(nav.press(short(Back), 5_000, None));
            assert!(nav.press(short(Select), 6_000, None));
            assert_eq!((nav.page(), nav.sport().sport()), (Page::SportPicker, sport));
            assert!(nav.press(short(Back), 7_000, None));
            assert_eq!(nav.page(), Page::Face);
            assert!(nav.press(short(Select), 8_000, None));
            assert_eq!(nav.tick(8_000 + GLANCE_MS - 1, None, false), None);
            assert_eq!(nav.tick(8_000 + GLANCE_MS, None, false), Some(Page::SportPicker));
            assert_eq!(nav.page(), Page::Face);
        }
    }

    /// While a workout records, Select on the face or the sport picker goes to its page, never
    /// the picker or another sport's.
    #[test]
    fn select_goes_to_the_recording_while_one_runs() {
        let select = short(LogicalButton::Select);
        for recording in RecordingPage::ALL {
            let mut nav = Nav::with(&Page::ALL);
            assert_eq!(nav.next(Page::Face, select, Some(recording)), recording.page());
            assert!(nav.show(Page::SportPicker, 0));
            for _ in RecordingPage::ALL {
                assert_eq!(nav.next(Page::SportPicker, select, Some(recording)), recording.page());
                nav.press(short(LogicalButton::Down), 0, None);
            }
            assert!(nav.press(select, 0, Some(recording)));
            assert_eq!(nav.page(), recording.page());
        }
    }

    /// An image without the sensor page has no sport picker or workout pages: Select leaves the
    /// face alone.
    #[test]
    fn an_image_without_the_sensor_page_has_no_sports() {
        let mut nav = Nav::new();
        for recording in [None, Some(RecordingPage::Squash)] {
            assert!(!nav.press(short(LogicalButton::Select), 0, recording));
            assert_eq!(nav.page(), Page::Face);
        }
        for page in OFF_THE_WAY {
            assert!(!nav.show(page, 0), "{page:?}");
        }
    }

    /// Up and Down off the workout pages, which are off their way, go to the face.
    #[test]
    fn up_and_down_from_a_workout_page_go_to_the_face() {
        let nav = Nav::with(&Page::ALL);
        for sport in RecordingPage::ALL {
            for button in [LogicalButton::Up, LogicalButton::Down] {
                assert_eq!(nav.next(sport.page(), short(button), None), Page::Face);
            }
        }
    }

    /// Select on the sensor page opens the picker; there Up and Down move its cursor, Select takes a
    /// row and Back leaves for the sensor page; it waits as long as the sensor page.
    #[test]
    fn the_picker_opens_from_the_sensor_page_and_keeps_its_buttons() {
        use LogicalButton::{Back, Down, Select, Up};
        let mut nav = Nav::with(&Page::ALL);
        for (button, does) in [(Up, Action::Move(-1)), (Down, Action::Move(1)), (Select, Action::Pick), (Back, Action::LeavePicker)] {
            assert_eq!(action(Page::Picker, short(button), None), Some(does));
            let to = if button == Back { Page::Sensor } else { Page::Picker };
            assert_eq!(nav.next(Page::Picker, short(button), None), to, "{button:?}");
        }
        assert_eq!(action(Page::Sensor, short(Select), None), Some(Action::OpenPicker));
        assert_eq!(action(Page::Sensor, Press { button: Select, long: true }, None), None);
        assert!(nav.show(Page::Sensor, 0));
        assert!(nav.press(short(Select), 1_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, false)), (Page::Picker, Some(1_000 + WORK_MS)));
        assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, false), None);
        assert_eq!(nav.tick(1_000 + WORK_MS, None, false), Some(Page::Picker));
        assert_eq!(nav.page(), Page::Face);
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
                for recording in [None, Some(RecordingPage::Cardio)] {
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
        assert_eq!(action(Page::Bluetooth, select, None), Some(Action::ToggleBluetooth));
        assert_eq!(action(Page::Bluetooth, held, None), None);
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

    /// Select on the system page wears the watch the next way and stays there; no other press acts.
    #[test]
    fn select_on_the_system_page_changes_the_wear_and_stays() {
        for pages in [&Page::WITHOUT_BLUETOOTH[..], &Page::ALL[..]] {
            let mut nav = Nav::with(pages);
            assert!(nav.show(Page::System, 1_000));
            assert!(!nav.press(short(LogicalButton::Select), 2_000, None));
            assert_eq!((nav.page(), nav.deadline_ms(None, false)), (Page::System, Some(2_000 + GLANCE_MS)));
        }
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

    #[test]
    fn select_during_passkey_entry_leaves_the_radio_alone() {
        assert_eq!(action(Page::Bluetooth, short(LogicalButton::Select), Some(PASSKEY)), None);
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
        assert_eq!((nav.page(), nav.deadline_ms(None, false)), (Page::Bluetooth, Some(2_000 + GLANCE_MS)));
        assert!(!nav.show(Page::Bluetooth, 3_000));
        assert_eq!(nav.deadline_ms(None, false), Some(3_000 + GLANCE_MS));
        let mut without = Nav::new();
        assert!(!without.show(Page::Bluetooth, 2_000));
        assert_eq!((without.page(), without.deadline_ms(None, false)), (Page::Face, None));
    }

    /// Glanced at, a page goes in seconds; worked at, in minutes, long enough to watch a strap's
    /// search; the face never; the Bluetooth page not while a pairing's digits wait.
    #[test]
    fn each_page_waits_as_long_as_it_is_used() {
        for pairing in [None, Some(PASSKEY), Some(COMPARE)] {
            assert_eq!(Page::Face.wait_ms(pairing, false), None);
            for page in [Page::Battery, Page::System, Page::About, Page::SportPicker] {
                assert_eq!(page.wait_ms(pairing, false), Some(GLANCE_MS), "{page:?}");
            }
            for page in [Page::Sensor, Page::Picker, Page::Workout, Page::Squash, Page::Volleyball] {
                assert_eq!(page.wait_ms(pairing, false), Some(WORK_MS), "{page:?}");
            }
        }
        assert_eq!(Page::Bluetooth.wait_ms(None, false), Some(GLANCE_MS));
        assert_eq!(Page::Bluetooth.wait_ms(Some(PASSKEY), false), None);
        assert_eq!(Page::Bluetooth.wait_ms(Some(COMPARE), false), None);
    }

    /// A pairing's digits keep the Bluetooth page up however long they wait; once they go, the
    /// page's usual wait runs from the last time it was shown or pressed.
    #[test]
    fn the_bluetooth_page_stays_through_a_pairing_then_waits_as_usual() {
        for pairing in [PASSKEY, COMPARE] {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.show(Page::Bluetooth, 1_000));
            assert_eq!(nav.deadline_ms(Some(pairing), false), None);
            assert_eq!(nav.tick(u64::MAX, Some(pairing), false), None);
            assert_eq!(nav.page(), Page::Bluetooth);
            // Held up while the digits wait, the page is shown again on each pass.
            assert!(!nav.show(Page::Bluetooth, 50_000));
            assert_eq!(nav.tick(50_000 + GLANCE_MS - 1, None, false), None);
            assert_eq!(nav.tick(50_000 + GLANCE_MS, None, false), Some(Page::Bluetooth));
        }
    }

    #[test]
    fn a_page_times_out_to_the_face_and_a_press_restarts_the_wait() {
        let mut nav = Nav::new();
        assert_eq!(nav.deadline_ms(None, false), None);
        assert!(nav.press(short(LogicalButton::Down), 1_000, None));
        assert_eq!(nav.deadline_ms(None, false), Some(1_000 + GLANCE_MS));
        assert_eq!(nav.tick(1_000 + GLANCE_MS - 1, None, false), None);
        assert!(!nav.press(short(LogicalButton::Select), 5_000, None));
        assert_eq!(nav.tick(1_000 + GLANCE_MS, None, false), None);
        assert_eq!(nav.page(), Page::Battery);
        assert_eq!(nav.tick(5_000 + GLANCE_MS, None, false), Some(Page::Battery));
        assert_eq!(nav.page(), Page::Face);
        assert_eq!(nav.deadline_ms(None, false), None);
        assert_eq!(nav.tick(u64::MAX, None, false), None);
    }

    /// The sensor page outlasts a glance and goes once its own wait has passed; a press restarts it.
    #[test]
    fn the_sensor_page_waits_minutes_and_a_press_restarts_the_wait() {
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Sensor, 0));
        assert_eq!(nav.tick(GLANCE_MS, None, false), None);
        assert!(!nav.press(Press { button: LogicalButton::Down, long: true }, 60_000, None));
        assert_eq!(nav.tick(WORK_MS, None, false), None);
        assert_eq!(nav.tick(60_000 + WORK_MS, None, false), Some(Page::Sensor));
    }

    /// A recording keeps a workout page up, and only those pages; once it ends the page's usual
    /// wait runs from the last press.
    #[test]
    fn the_workout_pages_stay_while_recording() {
        for page in every_page() {
            let kind = match page {
                Page::Workout => Some(RecordingPage::Cardio),
                Page::Squash => Some(RecordingPage::Squash),
                Page::Volleyball => Some(RecordingPage::Volleyball),
                _ => None,
            };
            assert_eq!(page.recording_kind(), kind, "{page:?}");
            if kind.is_none() {
                assert_eq!(page.wait_ms(None, true), page.wait_ms(None, false), "{page:?}");
            }
        }
        for page in [Page::Workout, Page::Squash, Page::Volleyball] {
            let mut nav = Nav::with(&Page::ALL);
            assert!(nav.show(page, 1_000));
            assert_eq!(nav.deadline_ms(None, true), None);
            assert_eq!(nav.tick(u64::MAX, None, true), None);
            assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, false), None);
            assert_eq!(nav.tick(1_000 + WORK_MS, None, false), Some(page));
            assert!(!Nav::new().show(page, 0), "not in an image without Bluetooth");
        }
    }

    #[test]
    fn the_face_never_times_out_and_the_deadline_saturates() {
        let mut nav = Nav::new();
        assert!(!nav.press(short(LogicalButton::Back), 0, None));
        assert_eq!(nav.tick(u64::MAX, None, false), None);
        nav.press(short(LogicalButton::Up), u64::MAX - 1, None);
        assert_eq!(nav.deadline_ms(None, false), Some(u64::MAX));
        assert_eq!(nav.tick(u64::MAX, None, false), Some(Page::About));
    }
}
