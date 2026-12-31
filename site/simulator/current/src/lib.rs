//! This tree's pages, with a phone, sensors, a receiver and a workout log that only pretend.

use std::num::NonZeroU8;

use sim::{Control, Kind, View};
use wrist_ble::policy::chip::{FaultCause, FAULT_RETRY};
use wrist_ble::policy::goals::MAX_PERIPHERALS;
use wrist_ble::policy::pairing::PAIRING_WINDOW;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::phone::{Ask, MAX_PHONES, NUMERIC_DEADLINE};
use wrist_ble::policy::plan::PlanHealth;
use wrist_ble::policy::profile::{CONCEPT2, HEART_RATE};
use wrist_ble::policy::status::{Admission as Admits, PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core, Unreachable, HIDE_AFTER};
use wrist_ble::{Instant, Millis, SixDigits};
use wrist_display::glass::pages::{
    self, About, Admission, Bluetooth, ChosenPage, Clock, Date, KeyNotice, Label, PickerRow, PickerScan, Restart, WindowEnd, EN_GB,
};
use wrist_display::glass::alarms::{compose_alarm_editor, compose_alarms};
use wrist_display::glass::bluetooth::compose_bluetooth;
use wrist_display::glass::peers::Sensor;
use wrist_display::glass::sensor::{compose_picker, compose_sensor};
use wrist_display::glass::system::{compose_about, compose_restart, compose_system};
use wrist_display::glass::face::{compose_face, compose_ringing};
use wrist_display::glass::lists::{compose_rows, Values};
use wrist_display::glass::text::{Across, Glass};
use wrist_display::glass::workout::{compose_ended, compose_ready, compose_told, compose_under_way, Ready, Shown, UnderWay};
use wrist_display::panel::Rotation;
use wrist_display::glass::sheet::{Look, Side};
use wrist_logic::alarm_editor::Editor;
use wrist_logic::buttons::{self, Buttons, Hold, Pushed, Sampled};
use wrist_logic::gnss::State as Gnss;
use wrist_logic::haptic::ALARM_FOR_MS;
use wrist_logic::power::ChargeNow;
use wrist_logic::pages::{held, Action, Arrival, Kind as Sport, LogicalButton, Nav, Page, Pairings, Press, Taker, Target};
use wrist_logic::picker::{Choice, ChosenRow, Name, Picker, Row as Heard, Scan};
use wrist_logic::time::alarms::{Alarm, Alarms, Checked, Days, Found, Minute, DAY};
use wrist_logic::time::{civil_of_seconds, Civil};
use wrist_logic::tuning::{Change, Scope, Setting, Tuning};
use wrist_logic::wear::{PhysicalButton, WearOrientation};
use wrist_logic::workout::{average_s_km, refusal, start_check, Act, Activity, Ended, EndedBy, Far, Notice, Page as WorkoutPage, Pressed, Progress, Recorded, Refusal, RowerState, ROUTE};
use wrist_workout::read::Ending;
use wrist_workout::record::{LapBy, Plan};
use wrist_workout::route::{Route, Sketch};

const LIT_FOR_MS: u64 = 3_000;
const DIGITS: SixDigits = SixDigits::from_low_digits(42_517);
/// How long the other device takes to finish a pairing the wearer agreed to.
const FINISHING_MS: u64 = 1_500;
const RESTARTING_MS: u64 = 1_200;
const SCAN_MS: u64 = 10_000;
/// What the scan hears: when, how strongly, its name, and which picker lists it.
const HEARD: [(u64, i8, &str, Target); 4] = [
    (700, -71, "Arm band", Target::HeartRate),
    (1_600, -52, "Chest strap", Target::HeartRate),
    (3_200, -88, "Gym strap 4", Target::HeartRate),
    (1_100, -60, "PM5 430000001", Target::Rower),
];
const EMPTY_LOG_ENTRIES: u32 = 30_000;
const NEARLY_FULL_WORKOUTS: u32 = 3;

const CHARGE: usize = 0;
const USB: usize = 1;
const WEAR: usize = 2;
const ALARMS: usize = 3;
const ALARM_STATE: usize = 4;
const PHONE: usize = 5;
const BONDED: usize = 6;
const NOTICE: usize = 7;
const STRAP: usize = 8;
const RATE: usize = 9;
const SPORT: usize = 10;
const GPS: usize = 11;
const ROWER: usize = 12;
const LOG: usize = 13;

const SHOWN: [Page; <Simulator as sim::Watch>::PAGES.len()] = [
    Page::Face,
    Page::Alarms,
    Page::Battery,
    Page::Bluetooth,
    Page::Sensor,
    Page::System,
    Page::About,
    Page::SportPicker,
    Page::Workout,
    Page::AlarmEditor,
    Page::Utilities,
    Page::Settings,
    Page::SetUp(Scope::Sport(Sport::Cardio)),
    Page::Advanced(Scope::Sport(Sport::Cardio)),
    Page::Display,
    Page::Screens(Sport::Running),
    Page::Edit(Scope::Sport(Sport::Cardio), Setting::Horizon),
];

const fn alarm(hour: u16, minute: u16, days: Days, on: bool) -> Alarm {
    Alarm { at: hour * 60 + minute, days, on }
}

const ALARM_SETS: [&[Alarm]; 3] = [
    &[],
    &[alarm(7, 0, Days::WEEKDAYS, true)],
    &[alarm(6, 30, Days::WEEKDAYS, true), alarm(9, 0, Days::WEEKENDS, true), alarm(13, 15, Days::ONCE, false), alarm(22, 0, Days::EVERY_DAY, true)],
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phone {
    Off,
    Starting,
    Discoverable,
    Connecting,
    Compare,
    Passkey,
    Finishing,
    Connected,
    Fault,
}

const PHONES: [Phone; 9] = [
    Phone::Off,
    Phone::Starting,
    Phone::Discoverable,
    Phone::Connecting,
    Phone::Compare,
    Phone::Passkey,
    Phone::Finishing,
    Phone::Connected,
    Phone::Fault,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strap {
    None,
    Finding,
    Connecting,
    Live,
    Quiet,
    Unstable,
    NoContact,
    Reconnecting,
    /// Lost with the radio, which is up again.
    Relinking,
    NotFound,
}

const STRAP_NAMES: &[&str] =
    &["none chosen", "looking", "connecting", "live", "gone quiet", "poor signal", "off the skin", "lost, reconnecting", "not found"];
const STRAP_STATES: [Strap; 9] = [
    Strap::None,
    Strap::Finding,
    Strap::Connecting,
    Strap::Live,
    Strap::Quiet,
    Strap::Unstable,
    Strap::NoContact,
    Strap::Reconnecting,
    Strap::NotFound,
];

#[derive(Clone, Copy)]
struct Session {
    id: u32,
    progress: Progress,
    since: u64,
}

impl Session {
    /// 0 for a button that went down before the start.
    fn elapsed(&self, now: u64) -> u32 {
        u32::try_from(now.saturating_sub(self.since) / 1000).unwrap_or(u32::MAX)
    }

    /// Pretend: 5:30 a kilometre, running or rowing.
    fn metres(&self, now: u64) -> u32 {
        self.progress.far(self.elapsed(now), 0).s.saturating_mul(100) / 33
    }

    fn lap(&mut self, now: u64, by: LapBy) {
        self.progress.lap(self.elapsed(now), self.metres(now), by);
    }

    /// A pretend route, winding round and round a park.
    #[allow(clippy::cast_possible_truncation, reason = "half a kilometre")]
    fn route(&self, now: u64) -> Sketch {
        let mut route = Route::default();
        for s in 0..self.far(now).s {
            let turn = f64::from(s) / 80.0;
            let out = 0.0018 + 0.0004 * libm::sin(turn * 3.0) + 0.0002 * libm::sin(turn * 0.31);
            route.record((450_000_000 + (out * libm::sin(turn) * 1e7) as i32, -750_000_000 + (out * 1.9 * libm::cos(turn) * 1e7) as i32));
        }
        route.sketch()
    }

    fn far(&self, now: u64) -> Far {
        self.progress.far(self.elapsed(now), self.metres(now))
    }
}

pub struct Simulator {
    now: u64,
    clock: Option<Civil>,
    nav: Nav,
    buttons: Buttons,
    wear: WearOrientation,
    hold: Hold,
    restart: Option<Restart>,
    restarted_at: Option<u64>,
    lit_until: Option<u64>,
    /// The light's end while a workout's menu or a start's warning holds it.
    question_lit: Option<u64>,
    compare_lit: bool,
    note: &'static str,
    charge: u8,
    usb: bool,
    alarms: Alarms,
    checked: Option<Checked>,
    editor: Editor,
    ringing_since: Option<u64>,
    phone: Phone,
    phone_since: u64,
    window_until: Option<u64>,
    bonded: u8,
    key: Option<KeyNotice>,
    strap: Strap,
    strap_since: u64,
    rate: u16,
    rower: Strap,
    rower_since: u64,
    /// By [`Target::slot`], each by its place in [`HEARD`].
    chosen: [Option<usize>; 2],
    picker: Option<(Target, Picker<usize>, u64)>,
    workout: WorkoutPage,
    session: Option<Session>,
    sessions: u32,
    /// Since when the receiver is on.
    receiver: Option<u64>,
    /// What the last recording to end came to.
    ended: Option<(u32, Ended)>,
    notice: Notice,
    /// Since when the page has shown why a recording ended, while it does.
    end_shown: Option<u64>,
    tuning: Tuning,
    gps: usize,
    log: usize,
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] =
        &["face", "alarms", "battery", "bluetooth", "sensor", "system", "about", "sports", "workout", "alarm-editor", "utilities", "settings", "set-up", "advanced", "display", "screens", "edit"];
    const CONTROLS: &'static [Control] = &[
        Control::new("charge", "Power", "Charge", Kind::Range { min: 0, max: 100, unit: "%" }),
        Control::new("usb", "Power", "On USB", Kind::Toggle),
        Control::new("wear", "Worn", "Worn", Kind::Choice(&["left wrist", "right wrist", "upside down"])),
        Control::new("alarms", "Alarms", "Alarms", Kind::Choice(&["none", "one", "several", "as set on the watch"])),
        Control::new("alarm-state", "Alarms", "Now", Kind::Choice(&["quiet", "ringing", "missed"])),
        Control::new(
            "phone",
            "Bluetooth",
            "Phone",
            Kind::Choice(&[
                "radio off",
                "radio starting",
                "none connected",
                "connecting",
                "pairing, comparing",
                "pairing, passkey",
                "pairing, finishing",
                "connected",
                "radio failed",
            ]),
        ),
        Control::new("bonded", "Bluetooth", "Paired devices", Kind::Range { min: 0, max: 8, unit: "" }),
        Control::new("key", "Bluetooth", "Key trouble", Kind::Choice(&["none", "phone kept an old key", "phone lost its key"])),
        Control::new("strap", "Heart-rate strap", "Strap", Kind::Choice(STRAP_NAMES)),
        Control::new("bpm", "Heart-rate strap", "Heart rate", Kind::Range { min: 30, max: 220, unit: "bpm" }),
        Control::new("sport", "Workout", "Sport", Kind::Choice(&["cardio", "running", "squash", "volleyball", "rowing"])),
        Control::new("gps", "Workout", "GPS receiver", Kind::Choice(&["finds a fix", "keeps looking", "loses its fix", "does not answer", "not fitted"])),
        Control::new("rower", "Workout", "Rowing machine", Kind::Choice(STRAP_NAMES)),
        Control::new("log", "Workout", "Workout log", Kind::Choice(&["empty", "nearly full", "not working"])),
    ];
    const REAL: &'static str = "The pages, where each press leads, the button timing, the timeouts, the alarms and their editor, the sensor \
        picker and the workout page's questions are this release's code. What happens between pages is the simulator's, copied from the app's; \
        the battery, phone, sensors, GPS receiver and workout log are pretend.";
    const SAMPLE_MS: u64 = buttons::SAMPLE_MS;

    fn boot() -> Self {
        let mut buttons = Buttons::new();
        buttons.sample(0, WearOrientation::LeftWrist, false, |_| false);
        Self {
            now: 0,
            clock: None,
            nav: {
                let mut nav = Nav::new();
                nav.tuned(Tuning::SUPPLIED, true);
                nav
            },
            buttons,
            wear: WearOrientation::LeftWrist,
            hold: Hold::default(),
            restart: None,
            restarted_at: None,
            lit_until: None,
            question_lit: None,
            compare_lit: false,
            note: "",
            charge: 82,
            usb: false,
            alarms: Alarms::new(),
            checked: None,
            editor: Editor::open(&Alarms::new()),
            ringing_since: None,
            phone: Phone::Connected,
            phone_since: 0,
            window_until: None,
            bonded: 1,
            key: None,
            strap: Strap::Live,
            strap_since: 0,
            rate: 72,
            rower: Strap::None,
            rower_since: 0,
            chosen: [Some(1), None],
            picker: None,
            workout: WorkoutPage::new(),
            session: None,
            sessions: 0,
            receiver: None,
            ended: None,
            notice: Notice::default(),
            end_shown: None,
            tuning: Tuning::SUPPLIED,
            gps: 0,
            log: 0,
        }
    }

    fn sample(&mut self, now: u64, down: u32) {
        self.now = now;
        if self.restarted_at.is_some() {
            self.buttons = Buttons::new();
            self.buttons.sample(self.physical(down), self.wear, false, |_| false);
            return;
        }
        self.hold.follow(&self.buttons, now, self.lit());
        let scrolls = self.nav.scrolls(self.hold.from_ms, self.ringing_since.is_some(), self.restart.is_some());
        let mut buttons = self.buttons;
        let sampled = buttons.sample(self.physical(down), self.wear, scrolls, |button| scrolls && self.at_once(button));
        self.buttons = buttons;
        match sampled {
            Sampled::Nothing => {}
            Sampled::Down => self.lit_until = self.lit_until.max(Some(now + LIT_FOR_MS)),
            Sampled::Press(press) => {
                self.note = "";
                self.press(press, self.hold.pushed(&self.buttons, now));
            }
            Sampled::Repeat(button) => {
                self.lit_until = self.lit_until.map(|_| now + LIT_FOR_MS);
                self.move_by(Press { button, long: false }, Pushed::step(now));
            }
            Sampled::Countdown(left) => {
                self.lit_until = None;
                self.restart = Some(Restart::In(u8::try_from(left).unwrap_or(u8::MAX)));
            }
            Sampled::Cancelled => {
                self.lit_until = Some(now + LIT_FOR_MS);
                self.restart = None;
            }
            Sampled::Reset => {
                self.restart = Some(Restart::Now);
                self.restarted_at = Some(now);
            }
        }
    }

    fn set(&mut self, now: u64, control: usize, value: i32) {
        self.now = now;
        let index = usize::try_from(value).unwrap_or(0);
        let word = u16::try_from(value).unwrap_or(0);
        match control {
            CHARGE => self.charge = u8::try_from(value).unwrap_or(0),
            USB => self.usb = value != 0,
            WEAR => self.wear = WearOrientation::ALL[index],
            ALARMS => {
                if let Some(&set) = ALARM_SETS.get(index) {
                    self.change(|alarms| {
                        alarms.clear();
                        for &alarm in set {
                            alarms.set(alarm);
                        }
                    });
                    self.editor = Editor::open(&self.alarms);
                }
            }
            ALARM_STATE => {
                self.ringing_since = None;
                self.checked = self.checked.map(|c| Checked { missed: value == 2, ..c });
                if value == 1 {
                    self.ring();
                }
            }
            PHONE => self.phone_now(PHONES[index]),
            BONDED => self.bonded = u8::try_from(value).unwrap_or(0),
            NOTICE => self.key_now([None, Some(KeyNotice::OldKey), Some(KeyNotice::LostBond)][index]),
            STRAP => self.sensor_now(Target::HeartRate, STRAP_STATES[index]),
            RATE => self.rate = word,
            SPORT => self.choose(Sport::ALL[index]),
            GPS => {
                self.gps = index;
                self.offer();
            }
            ROWER => self.sensor_now(Target::Rower, STRAP_STATES[index]),
            LOG => {
                self.log = index;
                if index == 2 {
                    if let Some(s) = self.session.take() {
                        self.came_to(&s);
                        self.notice = Notice::ended(Some(EndedBy::Lost), true);
                    }
                    self.receiver = None;
                }
            }
            _ => {}
        }
    }

    fn show(&mut self, now: u64, page: usize) {
        self.now = now;
        if SHOWN[page] == Page::AlarmEditor {
            self.editor = Editor::open(&self.alarms);
        }
        self.go_to(SHOWN[page]);
        if SHOWN[page].records() {
            self.workout.opened();
        }
    }

    fn clock_set(&mut self, before_s: Option<i64>, local_s: Option<i64>) {
        let minute = |s: Option<i64>| s.map(civil_of_seconds).and_then(Minute::of);
        if let Some(now) = minute(local_s) {
            self.checked = Some(self.alarms.calendar_set(self.checked, minute(before_s), now));
        }
    }

    fn tick(&mut self, now: u64, local_s: Option<i64>) {
        self.now = now;
        if self.restarted_at.is_some_and(|at| now >= at + RESTARTING_MS) {
            self.reset();
        }
        self.clock = local_s.map(civil_of_seconds);
        self.follow_clock();
        self.radio();
        if self.ringing_since.is_some_and(|at| now >= at + u64::from(ALARM_FOR_MS)) {
            self.ringing_since = None;
            self.lit_until = None;
        }
        if self.ringing_since.is_none() {
            self.nav.ring_over(now);
        }
        if let Some(page) = held(self.pairings().ask(), self.ringing_since.is_some(), self.notice.unseen().is_some()) {
            self.show_page(page);
        }
        if let Some(left) = self.nav.tick(now, self.pairings(), self.recording()) {
            self.left(left);
        }
        if self.nav.page() == Page::Workout {
            self.workout = self.workout.following(self.recorded());
            self.workout.meets(self.can_start());
            self.end_shown = self.notice.unseen().and(self.end_shown.or(Some(now)));
        }
        if let Some(s) = &mut self.session {
            if s.progress.laps_itself(s.metres(now)) {
                s.lap(now, LapBy::Distance);
            }
        }
        self.follow_receiver();
        self.light();
    }

    fn draw(&self, frame: &mut [u8]) {
        pages::render(frame, &self.glass());
    }

    fn view(&self) -> View {
        let index = |i: Option<usize>| i32::try_from(i.unwrap_or(0)).unwrap_or(0);
        let state = |s: Strap| index(STRAP_STATES.iter().position(|&t| t == if s == Strap::Relinking { Strap::Finding } else { s }));
        View {
            page: self.nav.page().name(),
            lines: self.lines(),
            buttons: PhysicalButton::ALL.map(|corner| self.wear.map(self.wear.as_drawn(corner)).label()),
            values: vec![
                self.charge.into(),
                self.usb.into(),
                self.wear.to_u8().into(),
                index(Some(ALARM_SETS.iter().position(|set| set.iter().copied().eq(self.alarms.iter())).unwrap_or(ALARM_SETS.len()))),
                if self.ringing_since.is_some() { 1 } else { i32::from(self.missed()) * 2 },
                index(PHONES.iter().position(|&p| p == self.phone)),
                self.bonded.into(),
                match self.key {
                    None => 0,
                    Some(KeyNotice::OldKey) => 1,
                    Some(KeyNotice::LostBond) => 2,
                },
                state(self.strap),
                self.rate.into(),
                index(Sport::ALL.iter().position(|&k| k == self.sport())),
                index(Some(self.gps)),
                state(self.rower),
                index(Some(self.log)),
            ],
            light: self.lit(),
            note: self.note,
        }
    }
}

impl Simulator {
    /// `down` by the buttons' places on the case rather than in the picture.
    fn physical(&self, down: u32) -> u32 {
        PhysicalButton::ALL
            .into_iter()
            .filter(|drawn| down & (1 << drawn.index()) != 0)
            .fold(0, |bits, drawn| bits | 1 << self.wear.as_drawn(drawn).index())
    }

    fn lit(&self) -> bool {
        self.lit_until.is_some() || self.compare_lit || self.ringing_since.is_some() || self.restart.is_some()
    }

    /// The app's `at_once`.
    fn at_once(&self, button: LogicalButton) -> bool {
        self.nav.at_once(button, self.now, self.pairings(), self.recording(), |taker| match taker {
            Taker::AlarmEditor => Some(self.editor.at_once(button, &self.alarms)),
            Taker::Workout if self.notice.unseen().is_some() => Some(true),
            Taker::Workout => self.workout.at_once(button, self.recorded(), &self.activity(), self.now, self.can_start(), self.offers_route(self.sport())),
            _ => None,
        })
    }

    /// The app's `on_press`.
    fn press(&mut self, press: Press, pushed: Pushed) {
        let lit = Some(self.now + LIT_FOR_MS);
        if self.restart.take().is_some() || self.ringing_since.take().is_some() {
            self.lit_until = lit;
            self.nav.ring_over(self.now);
            return;
        }
        let on_face = self.nav.page() == Page::Face;
        self.checked = self.checked.map(|c| c.pressed(press, on_face));
        if !press.long && !self.nav.comparing() {
            self.lit_until = lit;
        }
        self.move_by(press, pushed);
    }

    /// The pages' move for a press, or for a held Up or Down's next step.
    fn move_by(&mut self, press: Press, Pushed { down_ms: down, made_ms: made, lit }: Pushed) {
        let (pairings, recording) = (self.pairings(), self.recording());
        let Arrival { left, up, taker } = self.nav.arrive(press, down, self.now, pairings, recording);
        if let Some(left) = left {
            self.left(left);
        }
        if taker != Taker::Nobody && up.records() && self.notice.unseen().is_some() {
            self.notice = self.notice.pressed(lit, made, self.end_shown);
            self.nav.take(up, self.now);
            return;
        }
        match taker {
            Taker::Nobody => return,
            Taker::Pages => {}
            Taker::PickerBack => {
                if self.picker.as_mut().is_some_and(|(_, p, _)| p.back()) {
                    self.nav.take(up, self.now);
                    return;
                }
            }
            Taker::AlarmEditor => {
                let (editor, change) = self.editor.press(press, &self.alarms);
                if let Some(change) = change {
                    self.change(|alarms| change.apply(alarms));
                }
                if editor.is_some() {
                    self.nav.take(up, self.now);
                } else {
                    self.nav.back(self.now, recording);
                }
                self.editor = editor.unwrap_or(self.editor);
                return;
            }
            Taker::Workout => match self.press_workout(press, made) {
                Pressed::Pages => {}
                Pressed::Leaves => {
                    self.left(up);
                    self.nav.back(self.now, recording);
                    return;
                }
                Pressed::Kept(act) => {
                    self.nav.take(up, self.now);
                    if let Some(act) = act {
                        self.record(act);
                    }
                    return;
                }
                Pressed::Opens(target) => {
                    self.open_picker(target);
                    self.nav.take(Page::Picker(target), self.now);
                    return;
                }
            },
        }
        let pressed = self.nav.pressed(press, made, self.now, pairings, recording);
        let page = self.nav.page();
        if page != up {
            self.left(up);
        }
        if pressed.opened == Some(Page::Workout) {
            self.workout.opened();
        }
        if pressed.opened == Some(Page::AlarmEditor) {
            self.editor = Editor::open(&self.alarms);
        }
        if let Some(action) = pressed.action {
            self.act(action);
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::NextWear => self.wear = self.wear.next(),
            Action::Tune(change) => self.tune(change),
            Action::ToggleBluetooth => self.phone_now(if self.phone == Phone::Off { Phone::Starting } else { Phone::Off }),
            Action::TogglePairing => {
                if let Some(open) = self.bluetooth(self.core().phone).pairing_select() {
                    self.window_until = open.then(|| self.now + u64::from(PAIRING_WINDOW.0));
                }
            }
            Action::Compare(_, yes) => self.phone_now(if yes { Phone::Finishing } else { Phone::Discoverable }),
            Action::OpenPicker(target) => self.open_picker(target),
            Action::Move(by) => {
                if let Some((_, p, _)) = &mut self.picker {
                    p.step(by.into());
                }
            }
            Action::Pick => self.pick(),
        }
    }

    fn tune(&mut self, change: Change) {
        self.tuning.apply(change);
        self.offer();
    }

    fn offer(&mut self) {
        self.nav.tuned(self.tuning, self.fitted());
    }

    fn look(&self) -> Look<'static> {
        Look { under: self.nav.under(self.recording()).is_some(), ..Look::of(&self.tuning, Side::worn(self.wear), &EN_GB) }
    }

    fn open_picker(&mut self, target: Target) {
        let mut picker = Picker::open();
        match self.phone {
            Phone::Off if target == Target::Rower => self.phone_now(Phone::Starting),
            Phone::Off | Phone::Fault => picker.ended(true),
            _ => {}
        }
        self.picker = Some((target, picker, self.now));
        self.follow_picker();
    }

    fn follow_picker(&mut self) {
        if !self.radio_up() {
            return;
        }
        let Some((target, picker, _)) = &mut self.picker else { return };
        let chosen = self.chosen[target.slot()].map(|i| (i, Name::of(HEARD[i].2.as_bytes())));
        let state = if *target == Target::Rower { self.rower } else { self.strap };
        picker.follow(chosen, state == Strap::NotFound);
    }

    fn pick(&mut self) {
        let recording = self.recording();
        let Some((target, picker, _)) = &mut self.picker else { return };
        let target = *target;
        match picker.pick_unless_held(target.kept_by(recording)) {
            None | Some(Choice::ChosenPage) => return,
            Some(Choice::LookAgain) => return self.open_picker(target),
            Some(Choice::Sensor(i)) => {
                self.chosen[target.slot()] = Some(i);
                self.sensor_now(target, Strap::Finding);
            }
            Some(Choice::TryAgain) => self.sensor_now(target, Strap::Finding),
            Some(Choice::Forget) => self.sensor_now(target, Strap::None),
        }
        self.picker = None;
        self.nav.picked(target, self.now);
    }

    /// To `page` from the face.
    fn go_to(&mut self, page: Page) {
        self.left(self.nav.page());
        self.nav.pressed(Press { button: LogicalButton::Back, long: true }, self.now, self.now, self.pairings(), self.recording());
        self.nav.take(page, self.now);
    }

    fn show_page(&mut self, page: Page) {
        let before = self.nav.page();
        if self.nav.show(page, self.now) {
            self.covered(before);
        }
    }

    fn left(&mut self, page: Page) {
        if page.records() {
            self.workout.left();
            self.end_shown = None;
        }
        self.close_picker(page);
    }

    /// Another page over `page`, which comes back unless it is the picker.
    fn covered(&mut self, page: Page) {
        if page.records() {
            self.workout.covered();
            self.end_shown = None;
        }
        self.close_picker(page);
    }

    fn close_picker(&mut self, page: Page) {
        if matches!(page, Page::Picker(_)) {
            self.picker = None;
        }
    }

    /// As a boot would, the settings kept.
    fn reset(&mut self) {
        self.restart = None;
        self.restarted_at = None;
        self.nav = Nav::new();
        self.offer();
        self.key = None;
        self.picker = None;
        self.workout = WorkoutPage::new();
        self.notice = self.notice.at_boot(self.session.take().map(|_| Ending::Open));
        self.end_shown = None;
        self.window_until = None;
        self.receiver = None;
        self.lit_until = None;
        self.question_lit = None;
        self.compare_lit = false;
        self.ringing_since = None;
        self.sensor_now(Target::Rower, Strap::None);
        if self.strap != Strap::None {
            self.sensor_now(Target::HeartRate, Strap::Finding);
        }
        if self.phone != Phone::Off {
            self.phone_now(Phone::Starting);
        }
        self.note = "Held all the way, a button resets the watch into its bootloader. Here it starts again.";
    }

    /// The app's `compare_light` and `menu_light`, and a press's light over.
    fn light(&mut self) {
        match self.workout.waits_until_ms(self.now, self.recorded(), &self.activity()) {
            Some(off) if self.lit_until.is_none_or(|l| l < off) => (self.lit_until, self.question_lit) = (Some(off), Some(off)),
            Some(_) => {}
            None => {
                if self.question_lit.take().is_some_and(|off| self.lit_until == Some(off)) {
                    self.lit_until = None;
                }
            }
        }
        if self.nav.comparing() {
            self.lit_until = None;
            self.compare_lit = true;
        } else if std::mem::take(&mut self.compare_lit) {
            self.lit_until = Some(self.now + LIT_FOR_MS);
        }
        self.lit_until = self.lit_until.filter(|&off| self.now < off);
    }

    fn minute(&self) -> Option<Minute> {
        self.clock.and_then(Minute::of)
    }

    fn missed(&self) -> bool {
        self.checked.is_some_and(|c| c.missed)
    }

    fn follow_clock(&mut self) {
        let Some(now) = self.minute() else { return };
        let (found, after) = self.alarms.check(self.checked, now, 0);
        self.checked = Some(after);
        if found == Found::Ring {
            self.ring();
        }
    }

    fn change(&mut self, f: impl FnOnce(&mut Alarms)) {
        let Some(now) = self.minute() else { return f(&mut self.alarms) };
        let (found, after) = self.alarms.change(self.checked, now, 0, f);
        self.checked = Some(after);
        if found == Found::Ring {
            self.ring();
        }
    }

    fn ring(&mut self) {
        self.ringing_since = Some(self.now);
        self.covered(self.nav.page());
        self.nav.ring(self.now);
    }

    fn sport(&self) -> Sport {
        self.nav.workout_sport(self.recording())
    }

    /// The workout page for `sport`, by the sport picker.
    fn choose(&mut self, sport: Sport) {
        if self.session.is_some() {
            return;
        }
        self.go_to(Page::SportPicker);
        let press = |button| Press { button, long: false };
        while self.nav.sport() != sport {
            self.nav.pressed(press(LogicalButton::Down), self.now, self.now, Pairings::NONE, None);
        }
        self.nav.pressed(press(LogicalButton::Select), self.now, self.now, Pairings::NONE, None);
        self.workout.opened();
    }

    fn recording(&self) -> Option<Sport> {
        self.session.map(|s| s.progress.plan().kind())
    }

    fn fitted(&self) -> bool {
        self.gps != 4
    }

    fn offers_route(&self, sport: Sport) -> bool {
        Scope::Sport(sport).takes(Setting::Route) && self.fitted()
    }

    fn plan(&self) -> Plan {
        self.tuning.plan(self.sport(), self.fitted())
    }

    fn headroom(&self) -> Option<u32> {
        [Some(EMPTY_LOG_ENTRIES), Some(NEARLY_FULL_WORKOUTS * self.plan().typical()), None][self.log]
    }

    fn rower_state(&self) -> Option<RowerState> {
        let state = RowerState::of(self.rower != Strap::None, self.radio_up(), self.rower == Strap::NotFound);
        self.sport().records_rower().then(|| state.fresh(self.rower == Strap::Live))
    }

    fn can_start(&self) -> Result<u32, Refusal> {
        let left = self.headroom().map(|room| room / self.plan().typical().max(1));
        start_check(left, self.clock.is_some(), self.rower_state())
    }

    fn press_workout(&mut self, press: Press, made: u64) -> Pressed {
        let start = self.can_start();
        let route = self.offers_route(self.sport());
        self.workout.press(press, self.recorded(), &self.activity(), made, start, route)
    }

    /// What the recording `s`, just over, came to.
    fn came_to(&mut self, s: &Session) {
        self.ended = Some((s.id, s.progress.ended(s.elapsed(self.now), Some(s.metres(self.now)))));
    }

    fn record(&mut self, act: Act) {
        match act {
            Act::RetryRower => self.sensor_now(Target::Rower, Strap::Finding),
            Act::Route => {
                self.tune(Change::ToggleRoute(self.sport()));
            }
            Act::Lap(now) => {
                if let Some(s) = &mut self.session {
                    s.lap(now, LapBy::Wearer);
                }
            }
            Act::Pause | Act::Resume => {
                let now = self.now;
                if let Some(s) = &mut self.session {
                    let elapsed = s.elapsed(now);
                    if act == Act::Pause { s.progress.pause(elapsed) } else { s.progress.resume(elapsed) }
                }
            }
            Act::Stop(id) => {
                if let Some(s) = self.session.take_if(|s| s.id == id) {
                    self.came_to(&s);
                    self.notice = Notice::ended(None, false);
                }
            }
            Act::Start => {
                let refused = self.refusal();
                self.workout.tried(self.recorded(), refused);
                if refused.is_none() {
                    self.sessions += 1;
                    self.session = Some(Session { id: self.sessions, progress: Progress::new(self.plan()), since: self.now });
                    self.notice = Notice::Open;
                    self.follow_receiver();
                }
            }
        }
    }

    fn refusal(&self) -> Option<Refusal> {
        refusal(self.headroom().is_some(), self.clock.is_some(), self.rower_state())
    }

    /// The app's `workout::look_ahead`.
    fn follow_receiver(&mut self) {
        let ahead = self.nav.holds(Page::Workout) && self.notice.unseen().is_none() && self.workout.ready(self.recorded()) && self.headroom().is_some() && self.plan().gps();
        self.power_receiver(self.session.map_or(ahead, |s| s.progress.plan().gps()));
    }

    fn power_receiver(&mut self, on: bool) {
        self.receiver = on.then(|| self.receiver.unwrap_or(self.now));
    }

    fn gnss(&self) -> Gnss {
        let since = self.receiver.unwrap_or(self.now);
        let on = u32::try_from((self.now - since) / 1000).unwrap_or(u32::MAX);
        match (self.gps, on) {
            (3 | 4, 5..) => Gnss::Silent,
            (3 | 4, _) | (_, 0) => Gnss::Starting,
            (1, _) | (_, ..12) => Gnss::Searching { s: on },
            (2, 20..) => Gnss::Lost { s: on - 17 },
            _ => Gnss::Fixed { sats: NonZeroU8::new(9) },
        }
    }

    /// The app's `workout::followed`.
    fn recorded(&self) -> Recorded {
        match (self.session, self.ended) {
            (Some(s), _) => Recorded::Now(s.id),
            (None, Some((id, came))) => Recorded::Over(id, came),
            (None, None) => Recorded::None,
        }
    }

    fn activity(&self) -> Activity {
        self.session.map_or(Activity::new(self.sport()), |s| s.progress.activity(self.strap != Strap::None, self.tuning.screens()))
    }

    fn bpm(&self) -> Option<u16> {
        (self.radio_up() && matches!(self.strap, Strap::Live | Strap::Unstable)).then_some(self.rate)
    }

    /// The app's `workout::view`.
    fn recording_view(&self) -> Shown {
        if let Some(by) = self.notice.unseen() {
            return Shown::Told(by);
        }
        if let Some(s) = self.session {
            let (activity, far) = (self.activity(), s.far(self.now));
            let visit = self.workout.visit(self.recorded()).unwrap_or_default();
            let gps = s.progress.plan().gps().then(|| self.gnss());
            return Shown::Run(UnderWay {
                activity,
                visit,
                now_ms: self.now,
                far,
                pace: far.m.and_then(|m| average_s_km(far.s, m)).filter(|_| !activity.paused).map(|s| s / 5 * 5),
                laps: s.progress.laps(),
                bpm: self.bpm(),
                highest: self.tuning.value(Scope::Every, Setting::MaxHeart),
                gps,
                clock: self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: 0 }),
                charge: Some(self.charge),
                rower: self.rower_state(),
                route: if visit.up(&activity, self.now).is_some_and(|up| up.screen == ROUTE) { s.route(self.now) } else { Sketch::EMPTY },
                full_in: None,
                loss: None,
            });
        }
        if let Some(ended) = self.workout.ended(self.recorded()) {
            return Shown::Ended(ended);
        }
        let gps = self.plan().gps().then(|| self.gnss());
        Shown::Ready(Ready { kind: self.sport(), offer: self.workout.offer(self.now, self.can_start()), gps, strap: self.strap != Strap::None, bpm: self.bpm(), unarchived: false, on_set_up: self.workout.on_set_up() })
    }

    fn phone_now(&mut self, phone: Phone) {
        let was_up = self.radio_up();
        self.phone = phone;
        self.phone_since = self.now;
        let up = self.radio_up();
        if up && !was_up {
            for (target, state) in [(Target::HeartRate, self.strap), (Target::Rower, self.rower)] {
                match state {
                    Strap::None | Strap::NotFound => {}
                    Strap::Finding => self.sensor_now(target, Strap::Finding),
                    _ => self.sensor_now(target, Strap::Relinking),
                }
            }
        }
        if matches!(phone, Phone::Off | Phone::Fault) {
            self.key_now(None);
        }
        match &mut self.picker {
            Some((_, p, since)) if up && !was_up => (*p, *since) = (Picker::open(), self.now),
            Some((_, p, _)) if !up => p.radio_off(),
            _ => {}
        }
    }

    fn key_now(&mut self, key: Option<KeyNotice>) {
        self.key = key;
        self.nav.key_trouble(key.is_some());
    }

    fn paired(&mut self) {
        self.bonded = (self.bonded + 1).min(8);
        self.key_now(None);
        self.window_until = None;
        self.phone_now(Phone::Connected);
    }

    fn sensor_now(&mut self, target: Target, state: Strap) {
        let (heard, slot) = if target == Target::Rower { (3, 1) } else { (1, 0) };
        self.chosen[slot] = (state != Strap::None).then(|| self.chosen[slot].unwrap_or(heard));
        match target {
            Target::HeartRate => (self.strap, self.strap_since) = (state, self.now),
            Target::Rower => (self.rower, self.rower_since) = (state, self.now),
        }
    }

    fn radio_up(&self) -> bool {
        !matches!(self.phone, Phone::Off | Phone::Starting | Phone::Fault)
    }

    fn pairings(&self) -> Pairings {
        let mut links = [None; MAX_PHONES];
        links[0] = Some(self.core().phone);
        Pairings::of(links)
    }

    /// What the radio would do by itself.
    fn radio(&mut self) {
        let phone_for = self.now - self.phone_since;
        match self.phone {
            Phone::Starting if phone_for >= 1_500 => self.phone_now(Phone::Discoverable),
            Phone::Fault if phone_for >= u64::from(FAULT_RETRY.0) => self.phone_now(Phone::Starting),
            Phone::Finishing if phone_for >= FINISHING_MS => self.paired(),
            Phone::Compare | Phone::Passkey if phone_for >= u64::from(NUMERIC_DEADLINE.0) => self.phone_now(Phone::Discoverable),
            _ => {}
        }
        self.window_until = self.window_until.filter(|&until| self.now < until);
        let up = self.radio_up();
        if up {
            for (target, state, since) in [(Target::HeartRate, self.strap, self.strap_since), (Target::Rower, self.rower, self.rower_since)] {
                match state {
                    Strap::Finding | Strap::Relinking if self.now >= since + 2_000 => self.sensor_now(target, Strap::Connecting),
                    Strap::Connecting if self.now >= since + 2_000 => self.sensor_now(target, Strap::Live),
                    _ => {}
                }
            }
        }
        if let Some((target, picker, since)) = self.picker.as_mut().filter(|_| up) {
            for (i, &(after, rssi, name, of)) in HEARD.iter().enumerate() {
                if self.now >= *since + after {
                    picker.heard(i, rssi, Some(name.as_bytes()), of == *target);
                }
            }
            if self.now >= *since + SCAN_MS {
                picker.ended(false);
            }
        }
        self.follow_picker();
    }

    /// As the core would report it.
    fn core(&self) -> Core {
        let since = Millis(u32::try_from(self.now - self.phone_since).unwrap_or(u32::MAX));
        let pairing = |ask| PhoneStatus::Pairing { ask, left: Millis(0) };
        // The app's other pages hear of the radio only once it has started.
        let (radio, phone) = match self.phone {
            Phone::Off => (RadioStatus::Off, PhoneStatus::Off),
            Phone::Starting => (RadioStatus::Off, PhoneStatus::Unreachable { reason: Unreachable::Starting, since }),
            Phone::Discoverable => (RadioStatus::Ok, PhoneStatus::Discoverable { interval_ms: None }),
            Phone::Connecting => (RadioStatus::Ok, PhoneStatus::Securing),
            Phone::Compare => (RadioStatus::Ok, pairing(Some(Ask::Compare(DIGITS)))),
            Phone::Passkey => (RadioStatus::Ok, pairing(Some(Ask::Passkey(DIGITS)))),
            Phone::Finishing => (RadioStatus::Ok, pairing(None)),
            Phone::Connected => (RadioStatus::Ok, PhoneStatus::Connected),
            Phone::Fault => (RadioStatus::Fault(FaultCause::StartFailed), PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at: Instant(0) }),
        };
        let mut peers = [None; MAX_PERIPHERALS];
        for (target, profile, value) in [(Target::HeartRate, &HEART_RATE, self.rate), (Target::Rower, &CONCEPT2, 24)] {
            peers[target.slot()] = self.sensor_state(target, value, profile.quiet).map(|state| PeerStatus { kind: profile.kind, unit: profile.unit, state });
        }
        Core { radio, phone, links: [None; MAX_PHONES], peers, plan: PlanHealth::Ok, drift: Millis(0), pairing: Admits::Locked }
    }

    fn sensor_state(&self, target: Target, value: u16, quiet: Millis) -> Option<PeerState> {
        let (state, since) = if target == Target::Rower { (self.rower, self.rower_since) } else { (self.strap, self.strap_since) };
        let since = Millis(u32::try_from(self.now - since).unwrap_or(u32::MAX));
        Some(match state {
            Strap::None => return None,
            Strap::Finding => PeerState::Finding { slow: false, since },
            Strap::Connecting => PeerState::Connecting,
            Strap::Live => PeerState::Live { value, age: Millis(0), current: true },
            Strap::Quiet => {
                let age = Millis(since.0.saturating_add(quiet.0));
                PeerState::Quiet { value: (age <= HIDE_AFTER).then_some(value), age }
            }
            Strap::Unstable => PeerState::Unstable { value: Some(value), age: Millis(0), current: true },
            Strap::NoContact => PeerState::NoContact,
            Strap::Reconnecting | Strap::Relinking => PeerState::Reconnecting { since, attempts: 2 },
            Strap::NotFound => PeerState::Stopped(StopReason::NotFound),
        })
    }

    /// What the page says: a list read down, the row chosen marked, then its strip.
    fn lines(&self) -> Vec<String> {
        let start = self.nav.page() == Page::Workout && matches!(self.recording_view(), Shown::Ready(_));
        let band = (start || self.nav.rows().is_some()).then(|| self.look().scheme.base.reversed().ground);
        let mut marked = false;
        let glass = self.glass();
        let mut lines: Vec<_> = glass.lines().collect();
        if band.is_some() {
            lines.sort_by_key(|l| (matches!(l.across, Across::Middle(_)), l.baseline));
        }
        lines
            .into_iter()
            .map(|l| {
                let chosen = !marked && Some(l.paint.ground) == band;
                marked |= chosen;
                format!("{}{}", if chosen { "> " } else { "" }, l.text())
            })
            .collect()
    }

    fn glass(&self) -> Glass {
        let look = self.look();
        if let Some(restart) = self.restart {
            return compose_restart(restart, Rotation::of(self.wear), look).0;
        }
        let core = self.core();
        let next = self.checked.zip(self.minute());
        let ring = next.and_then(|(checked, now)| self.alarms.next_ring(checked, now));
        let clock = self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: c.second });
        let status = pages::Status {
            clock,
            date: self.clock.map(|c| Date { year: c.year, month: c.month, day: c.day }),
            soc_pct: Some(self.charge),
            alarm: ring.is_some_and(|(_, minutes)| minutes <= u32::from(DAY)),
            missed: self.missed(),
            see_bluetooth: self.key.is_some() || self.phone == Phone::Fault,
            recording: self.session.is_some(),
        };
        let (glass, _) = match self.nav.page() {
            Page::Face if self.ringing_since.is_some() => compose_ringing(clock, look),
            Page::Face => compose_face(self.tuning.face(), &status, look),
            Page::Alarms => compose_alarms(self.alarms.summary(next), self.nav.glance_at(), look),
            Page::AlarmEditor => {
                let rings_in = |alarm| next.and_then(|(checked, now)| self.alarms.minutes_to_ring(alarm, checked, now));
                compose_alarm_editor(&self.editor.view(&self.alarms, rings_in), look)
            }
            Page::Battery => pages::compose_battery(ChargeNow::of(self.charge), Some(self.usb), self.nav.glance_at(), look),
            Page::Bluetooth => compose_bluetooth(&self.bluetooth(core.phone), self.nav.bluetooth(self.now, self.pairings()), look),
            Page::Sensor => compose_sensor(&Sensor::of(&core), self.nav.glance_at(), look),
            Page::Workout => match self.recording_view() {
                Shown::Ready(ready) => compose_ready(&ready, look),
                Shown::Run(run) => compose_under_way(&run, look),
                Shown::Told(by) => compose_told(by, look),
                Shown::Ended(ended) => compose_ended(&ended, look),
            },
            Page::Picker(_) => compose_picker(&self.picker_view(), look),
            Page::System => compose_system(self.wear, look),
            Page::About => {
                let image = sim::image!();
                compose_about(&About { version: image.version, build: image.build, crc: image.crc }, look)
            }
            _ => {
                let values = Values {
                    alarms: self.alarms.summary(next),
                    phone: core.phone,
                    strap: self.strap != Strap::None,
                    rower: self.rower != Strap::None,
                    wear: self.wear,
                    tuning: self.tuning,
                    gps: self.fitted(),
                };
                compose_rows(&self.nav, &values, &status, look)
            }
        };
        glass
    }

    /// The clock's time this many seconds on, to the minute.
    fn clock_in(&self, seconds: u64) -> Option<Clock> {
        self.clock.map(|c| {
            let s = (u64::from(c.hour) * 3600 + u64::from(c.minute) * 60 + u64::from(c.second) + seconds) % 86_400;
            Clock { h: u8::try_from(s / 3600).unwrap_or(0), m: u8::try_from(s / 60 % 60).unwrap_or(0), s: 0 }
        })
    }

    fn bluetooth(&self, phone: PhoneStatus) -> Bluetooth {
        let retry_s = u64::from(FAULT_RETRY.0 / 1000).saturating_sub((self.now - self.phone_since) / 1000);
        let window = self.window_until.map(|until| self.clock_in((until - self.now) / 1000).map_or(WindowEnd::ClockUnset, WindowEnd::At));
        Bluetooth {
            phone,
            bonded: Some(self.bonded),
            key: self.key,
            retry: self.clock_in(retry_s).filter(|_| self.phone == Phone::Fault),
            pairing: match window {
                Some(end) if self.bonded > 0 && self.radio_up() => Admission::Until(end),
                _ if self.bonded == 0 && self.radio_up() => Admission::Open,
                _ => Admission::Locked,
            },
        }
    }

    fn picker_view(&self) -> pages::Picker {
        let Some((target, picker, _)) = &self.picker else { return pages::Picker::window(&[], 0, PickerScan::Looking) };
        let mut page = None;
        let rows: Vec<PickerRow> = picker
            .rows()
            .iter()
            .flatten()
            .map(|&Heard::Sensor { name, chosen, .. }| {
                let label = Label::new(name.as_str());
                if chosen {
                    page = picker.chosen_page().map(|at| ChosenPage {
                        label,
                        try_again: picker.chosen_rows().contains(&ChosenRow::TryAgain),
                        selected: picker.chosen_rows().iter().position(|&r| r == at).unwrap_or(0),
                    });
                }
                PickerRow::Sensor { label, chosen }
            })
            .collect();
        let scan = match picker.scan {
            Scan::Looking => PickerScan::Looking,
            Scan::Done => PickerScan::Done,
            Scan::Refused => PickerScan::Refused,
            Scan::Off => PickerScan::Off,
        };
        pages::Picker { target: *target, page, held: picker.refused(target.kept_by(self.recording())), ..pages::Picker::window(&rows, picker.selected(), scan) }
    }
}

sim::export!(Simulator);
