//! Which page is on the glass, and where each press moves it.

use wrist_ble::policy::phone::Ask;
use wrist_ble::SixDigits;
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
    /// Choosing the sensor: from the sensor page's Select, not on the way of Up and Down.
    Picker,
    /// Choosing a sport to record: from the face's Select, not on the way of Up and Down.
    SportPicker,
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
            Self::Picker => "picker",
            Self::SportPicker => "sports",
        }
    }

    /// The page on Up and Down's way an image needs for this one: the sensor page for those that
    /// use its strap.
    #[must_use]
    pub const fn needs(self) -> Self {
        match self {
            Self::Picker | Self::SportPicker | Self::Workout => Self::Sensor,
            page => page,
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

/// How long after a comparison goes Select on the Bluetooth page is not yet the radio's switch:
/// a press meant as its answer may still be on the way.
pub const SETTLE_MS: u64 = 2_000;

/// How long a comparison's digits are on the glass before a Select made then is their yes: it
/// covers a press already on its way when they appeared, however long it is held.
pub const READ_MS: u64 = 500;

/// A pairing's comparison, as the pages last saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comparison {
    None,
    /// These digits, drawn on its page since then in the image's milliseconds.
    Asking(SixDigits, u64),
    /// Gone since then, in the image's milliseconds.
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
        if press.long {
            return page;
        }
        match (page, press.button) {
            // The picker's Select leaves only once a row is taken ([`Nav::show`]).
            (Page::Sensor, LogicalButton::Select) | (Page::Picker, LogicalButton::Up | LogicalButton::Down | LogicalButton::Select) => return Page::Picker,
            (Page::Picker, LogicalButton::Back) => return Page::Sensor,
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

    /// Apply `press`, made at `made_ms` and given at `now_ms`, while `pairing` waits and a workout
    /// is `recording` or not. A page whose wait has passed is left first, so the press goes to
    /// the face. A comparison takes a yes only from a press made once its digits had been on the
    /// glass for [`READ_MS`], however long it was then held, and one just gone leaves the radio's
    /// switch alone ([`Nav::settling`]).
    pub fn pressed(&mut self, press: Press, made_ms: u64, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Pressed {
        if !matches!(pairing, Some(Ask::Compare(_))) {
            self.gone(now_ms);
        }
        let before = (self.page, self.sport);
        let left = self.time_out(now_ms, pairing, recording);
        let action = match action(self.page, press, pairing) {
            Some(Action::ToggleBluetooth) if self.settling(now_ms) => None,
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

    /// Whether `pairing` compares, which digits and since when, noted at `now_ms` by the pass
    /// that draws them ([`Nav::tick`]).
    fn see(&mut self, now_ms: u64, pairing: Option<Ask>) {
        match (pairing, self.comparison) {
            // Its digits are on the glass only once its page is up.
            (Some(Ask::Compare(_)), _) if !matches!(self.page, Page::Bluetooth) => {}
            (Some(Ask::Compare(digits)), Comparison::Asking(asked, _)) if digits == asked => {}
            (Some(Ask::Compare(digits)), _) => self.comparison = Comparison::Asking(digits, now_ms),
            _ => self.gone(now_ms),
        }
    }

    /// The comparison no longer asked, noted at `now_ms`.
    fn gone(&mut self, now_ms: u64) {
        if matches!(self.comparison, Comparison::Asking(..)) {
            // It held the page, however long since the last press: the wait starts now.
            if matches!(self.page, Page::Bluetooth) {
                self.pressed_at_ms = now_ms;
            }
            self.comparison = Comparison::Gone(now_ms);
        }
    }

    /// A comparison's digits are on the glass: the light stays on for as long.
    #[must_use]
    pub const fn comparing(&self) -> bool {
        matches!(self.comparison, Comparison::Asking(..))
    }

    /// `digits` had been on the glass for [`READ_MS`] at `made_ms`.
    fn read(&self, digits: SixDigits, made_ms: u64) -> bool {
        matches!(self.comparison, Comparison::Asking(asked, since) if asked == digits && made_ms >= since.saturating_add(READ_MS))
    }

    /// A comparison went less than [`SETTLE_MS`] before `now_ms`: the Bluetooth page shows no
    /// switch, and Select throws none.
    #[must_use]
    pub const fn settling(&self, now_ms: u64) -> bool {
        matches!(self.comparison, Comparison::Gone(at) if now_ms < at.saturating_add(SETTLE_MS))
    }

    /// When the page's wait ends while `pairing` waits and a workout is `recording` or not:
    /// `None` while the page stays ([`Page::wait_ms`]).
    const fn wait_ends_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        match (self.page.wait_ms(pairing, recording), self.page, self.comparison) {
            // Nobody pressed at the comparison that brought the page up: it goes as its switch
            // would come back, live to a press in the dark.
            (Some(_), Page::Bluetooth, Comparison::Gone(at)) if self.unpressed => Some(at.saturating_add(SETTLE_MS)),
            (Some(wait), ..) => Some(self.pressed_at_ms.saturating_add(wait)),
            (None, ..) => None,
        }
    }

    /// When [`Nav::tick`] next has something to do, or the Bluetooth page its switch to draw
    /// again, while `pairing` waits and a workout is `recording` or not.
    #[must_use]
    pub fn deadline_ms(&self, pairing: Option<Ask>, recording: Option<Kind>) -> Option<u64> {
        let switch = match (self.page, self.comparison) {
            (Page::Bluetooth, Comparison::Gone(at)) => Some(at.saturating_add(SETTLE_MS)),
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
    pub fn tick(&mut self, now_ms: u64, pairing: Option<Ask>, recording: Option<Kind>) -> Option<Page> {
        self.see(now_ms, pairing);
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
    const OFF_THE_WAY: [Page; 3] = [Page::Picker, Page::SportPicker, Page::Workout];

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
                assert_eq!(action(Page::SportPicker, short(button), None), None);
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
        for (button, does) in [(Up, Action::Move(-1)), (Down, Action::Move(1)), (Select, Action::Pick), (Back, Action::LeavePicker)] {
            assert_eq!(action(Page::Picker, short(button), None), Some(does));
            let to = if button == Back { Page::Sensor } else { Page::Picker };
            assert_eq!(nav.next(Page::Picker, short(button), None), to, "{button:?}");
        }
        assert_eq!(action(Page::Sensor, short(Select), None), Some(Action::OpenPicker));
        assert_eq!(action(Page::Sensor, Press { button: Select, long: true }, None), None);
        assert!(nav.show(Page::Sensor, 0));
        assert!(nav.press(short(Select), 1_000, None));
        assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::Picker, Some(1_000 + WORK_MS)));
        assert_eq!(nav.tick(1_000 + WORK_MS - 1, None, None), None);
        assert_eq!(nav.tick(1_000 + WORK_MS, None, None), Some(Page::Picker));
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
            assert_eq!((nav.page(), nav.deadline_ms(None, None)), (Page::System, Some(2_000 + GLANCE_MS)));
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

    /// A press as a page's wait ends finds the face, as one after the page had gone would.
    #[test]
    fn a_press_past_a_pages_wait_goes_to_the_face() {
        use LogicalButton::{Down, Select};
        let mut nav = Nav::with(&Page::ALL);
        assert!(nav.show(Page::Bluetooth, 1_000));
        let due = 1_000 + GLANCE_MS;
        assert_eq!((nav.at(due - 1, None, None), nav.at(due, None, None)), (Page::Bluetooth, Page::Face));
        assert_eq!(nav.at(due, Some(COMPARE), None), Page::Bluetooth);
        assert_eq!(nav.pressed(short(Select), due - 1, due - 1, None, None), Pressed { left: None, moved: false, action: Some(Action::ToggleBluetooth) });
        let due = due - 1 + GLANCE_MS;
        let mut late = nav;
        assert_eq!(late.pressed(short(Select), due, due, None, None), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!((late.page(), late.deadline_ms(None, None)), (Page::SportPicker, Some(due + GLANCE_MS)));
        let mut late = nav;
        assert_eq!(late.pressed(short(Down), due, due, None, None), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!(late.page(), Page::Battery);
        let mut without = Nav::new();
        assert!(without.show(Page::System, 0));
        assert_eq!(without.pressed(short(Select), GLANCE_MS, GLANCE_MS, None, None), Pressed { left: Some(Page::System), moved: true, action: None });
        assert_eq!(without.page(), Page::Face);
        // A pairing's digits keep their page, and a recording its own, however late the press.
        assert_eq!(nav.pressed(short(Select), u64::MAX, u64::MAX, Some(COMPARE), None).left, None);
        assert!(nav.show(Page::Workout, 0));
        assert_eq!(nav.pressed(short(Select), u64::MAX, u64::MAX, None, Some(Kind::Cardio)), Pressed { left: None, moved: false, action: None });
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
        assert_eq!(nav.pressed(Press { button: LogicalButton::Select, long: true }, 2_000, 2_000, Some(COMPARE), None), UNMOVED);
        nav
    }

    /// A Select meant as a comparison's answer, landing once it has gone, is not the radio's
    /// switch, whoever saw it go first and whatever the pairing asks next.
    #[test]
    fn select_is_not_the_switch_just_after_a_comparison() {
        let select = short(LogicalButton::Select);
        for after in [None, Some(PASSKEY)] {
            let mut nav = compared();
            assert_eq!(nav.tick(3_000, after, None), None);
            assert!(nav.settling(3_000) && nav.settling(3_000 + SETTLE_MS - 1));
            assert_eq!(nav.pressed(select, 3_000, 3_000, None, None), UNMOVED);
            assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None), UNMOVED);

            let mut nav = compared();
            assert_eq!(nav.pressed(select, 3_000, 3_000, after, None), UNMOVED);
            assert_eq!(nav.pressed(select, 3_000 + SETTLE_MS - 1, 3_000 + SETTLE_MS - 1, None, None), UNMOVED);
        }
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 3_000, 3_000, Some(COMPARE), None).action, Some(Action::Compare(DIGITS, true)));
        assert_eq!(nav.pressed(select, 3_300, 3_300, None, None), UNMOVED);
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
        assert_eq!(nav.pressed(select, 4_000 + READ_MS, 4_000 + READ_MS, Some(COMPARE), None).action, Some(Action::Compare(DIGITS, true)));
        nav.tick(6_400, None, None);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS - 1, 6_400 + SETTLE_MS - 1, None, None), UNMOVED);
        assert_eq!(nav.pressed(select, 6_400 + SETTLE_MS, 6_400 + SETTLE_MS, None, None), SWITCHED);
    }

    /// Only the switch waits: the other buttons, and the other pages' Select, do as ever.
    #[test]
    fn a_comparison_just_gone_holds_up_only_the_switch() {
        for button in [LogicalButton::Up, LogicalButton::Down, LogicalButton::Back] {
            let (mut settling, mut settled) = (compared(), Nav::with(&Page::ALL));
            settled.show(Page::Bluetooth, 0);
            assert_eq!(settling.pressed(short(button), 3_000, 3_000, None, None), settled.pressed(short(button), 3_000, 3_000, None, None));
            assert_eq!(settling.page(), settled.page());
        }
        let mut nav = compared();
        nav.tick(3_000, None, None);
        nav.show(Page::System, 3_000);
        assert_eq!(nav.pressed(short(LogicalButton::Select), 3_100, 3_100, None, None).action, Some(Action::NextWear));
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
        assert_eq!(late.pressed(select, gone + SETTLE_MS, gone + SETTLE_MS, None, None), Pressed { left: Some(Page::Bluetooth), moved: true, action: None });
        assert_eq!(late.page(), Page::SportPicker);
        // A press while it says so is someone at the watch: the page waits as from any press.
        assert_eq!(there.pressed(select, gone + 500, gone + 500, None, None), UNMOVED);
        assert_eq!(there.tick(gone + SETTLE_MS, None, None), None);
        assert_eq!(there.pressed(select, gone + SETTLE_MS, gone + SETTLE_MS, None, None), SWITCHED);
        assert_eq!(there.deadline_ms(None, None), Some(gone + SETTLE_MS + GLANCE_MS));
        // So is its answer.
        let mut nav = compared();
        assert_eq!(nav.pressed(select, 1_000 + READ_MS, 1_000 + READ_MS, Some(COMPARE), None).action, Some(Action::Compare(DIGITS, true)));
        assert_eq!(nav.tick(3_500, None, None), None);
        assert_eq!(nav.tick(3_500 + GLANCE_MS - 1, None, None), None);
        assert_eq!(nav.tick(3_500 + GLANCE_MS, None, None), Some(Page::Bluetooth));
        // A page the wearer pressed to is theirs, whatever comes and goes on it.
        let mut nav = Nav::with(&Page::ALL);
        nav.pressed(short(LogicalButton::Down), 100, 100, None, None);
        nav.pressed(short(LogicalButton::Down), 300, 300, None, None);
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
        let mut nav = Nav::with(&Page::ALL);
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
        let mut nav = Nav::with(&Page::ALL);
        nav.tick(1_000, Some(COMPARE), None);
        nav.pressed(short(LogicalButton::Up), 1_500, 1_500, Some(COMPARE), None);
        nav.tick(9_000, Some(COMPARE), None);
        assert!(nav.show(Page::Bluetooth, 9_000));
        nav.tick(9_000, Some(COMPARE), None);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS - 1, 9_000 + READ_MS - 1, Some(COMPARE), None), UNMOVED);
        assert_eq!(nav.pressed(select, 9_000 + READ_MS, 9_000 + READ_MS, Some(COMPARE), None), yes);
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
        let mut passkey = Nav::with(&Page::ALL);
        passkey.show(Page::Bluetooth, 0);
        passkey.tick(1_000, Some(PASSKEY), None);
        assert!(!passkey.comparing());
    }

    /// The display sleeps until the deadline read after its pass, with no tick between: a tick
    /// leaves none due, or a pass woken by one would be woken by it again.
    #[test]
    fn a_tick_leaves_no_deadline_due() {
        let asks = [None, Some(PASSKEY), Some(COMPARE)];
        for page in every_page() {
            for (first, second, third) in asks.into_iter().flat_map(|a| asks.into_iter().flat_map(move |b| asks.into_iter().map(move |c| (a, b, c)))) {
                for pressed in [false, true] {
                    for dt in [0, 1, SETTLE_MS - 1, SETTLE_MS, GLANCE_MS - 1, GLANCE_MS, WORK_MS] {
                        let mut nav = Nav::with(&Page::ALL);
                        nav.show(page, 0);
                        nav.tick(1_000, first, None);
                        if pressed {
                            nav.pressed(short(LogicalButton::Select), 1_500, 1_500, first, None);
                        }
                        nav.tick(2_000, second, None);
                        for now in [2_000 + dt, 2_000 + dt + SETTLE_MS] {
                            nav.tick(now, third, None);
                            assert!(nav.deadline_ms(third, None).is_none_or(|due| due > now), "{page:?} {first:?} {second:?} {third:?} {pressed} {dt}");
                            nav.show(Page::Bluetooth, now);
                            nav.tick(now, third, None);
                            assert!(nav.deadline_ms(third, None).is_none_or(|due| due > now), "{page:?} {first:?} {second:?} {third:?} {pressed} {dt} shown");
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
            for page in [Page::Sensor, Page::Picker, Page::Workout] {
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
