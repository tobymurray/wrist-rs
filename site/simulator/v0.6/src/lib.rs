//! The 0.6 releases' pages, with a phone, straps and a scan that only pretend.

use sim::{Control, Held, Hold, Kind, View};
use wrist_ble::policy::chip::{FaultCause, FAULT_RETRY};
use wrist_ble::policy::goals::MAX_PERIPHERALS;
use wrist_ble::policy::peripheral::StopReason;
use wrist_ble::policy::plan::PlanHealth;
use wrist_ble::policy::profile::HEART_RATE;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core, Unreachable, HIDE_AFTER};
use wrist_ble::{Instant, Millis};
use wrist_display::glass::pages::{self, About, Battery, Bluetooth, ChosenPage, Clock, Date, Label, PickerRow, PickerScan, EN_GB, FACES};
use wrist_display::glass::peers::{Row, Sensor};
use wrist_display::glass::text::Glass;
use wrist_logic::haptic::ALARM_FOR_MS;
use wrist_logic::pages::{action, held, Action, Button, KeyNotice, Nav, Page, Pairing, Press, Prompt};
use wrist_logic::picker::{Choice, ChosenRow, Name, Picker, Row as Heard, Scan};
use wrist_logic::time::alarm::{minute_of_day, Alarm, Found};
use wrist_logic::time::{civil_of_seconds, Civil};

const LIT_FOR_MS: u64 = 3_000;
const DIGITS: u32 = 42_517;
const SCAN_MS: u64 = 10_000;
/// The straps the scan hears: when, how strongly, and their names.
const STRAPS: [(u64, i8, &str); 3] = [(700, -71, "Arm band"), (1_600, -52, "Chest strap"), (3_200, -88, "Gym strap 4")];

const CHARGE: usize = 0;
const USB: usize = 1;
const CELL: usize = 2;
const ALARM_ON: usize = 3;
const ALARM_AT: usize = 4;
const ALARM_STATE: usize = 5;
const PHONE: usize = 6;
const BONDED: usize = 7;
const NOTICE: usize = 8;
const STRAP: usize = 9;
const RATE: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phone {
    Off,
    Starting,
    Discoverable,
    Connecting,
    Compare,
    Passkey,
    Connected,
    Fault,
}

const PHONES: [Phone; 8] =
    [Phone::Off, Phone::Starting, Phone::Discoverable, Phone::Connecting, Phone::Compare, Phone::Passkey, Phone::Connected, Phone::Fault];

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

pub struct Simulator {
    now: u64,
    clock: Option<Civil>,
    nav: Nav,
    hold: Hold,
    lit_until: Option<u64>,
    note: &'static str,
    charge: u8,
    usb: bool,
    cell_mv: u32,
    alarm: Alarm,
    ringing_since: Option<u64>,
    phone: Phone,
    phone_since: u64,
    prompt: Prompt,
    bonded: u8,
    key: KeyNotice<u8>,
    strap: Strap,
    strap_since: u64,
    rate: u16,
    /// By its place in [`STRAPS`].
    chosen: Option<usize>,
    picker: Option<(Picker<usize>, u64)>,
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] = &["face", "battery", "bluetooth", "sensor", "about"];
    const CONTROLS: &'static [Control] = &[
        Control::new("charge", "Power", "Charge", Kind::Range { min: 0, max: 100, unit: "%" }),
        Control::new("usb", "Power", "On USB", Kind::Toggle),
        Control::new("cell", "Power", "Cell", Kind::Range { min: 3_300, max: 4_450, unit: "mV" }),
        Control::new("alarm", "Alarm", "On", Kind::Toggle),
        Control::new("alarm-at", "Alarm", "Time", Kind::Time),
        Control::new("alarm-state", "Alarm", "Now", Kind::Choice(&["quiet", "ringing", "missed"])),
        Control::new(
            "phone",
            "Bluetooth",
            "Phone",
            Kind::Choice(&["radio off", "radio starting", "none connected", "connecting", "pairing, comparing", "pairing, passkey", "connected", "radio failed"]),
        ),
        Control::new("bonded", "Bluetooth", "Paired devices", Kind::Range { min: 0, max: 8, unit: "" }),
        Control::new("key", "Bluetooth", "Key trouble", Kind::Choice(&["none", "phone kept an old key", "phone lost its key"])),
        Control::new(
            "strap",
            "Heart-rate strap",
            "Strap",
            Kind::Choice(&["none chosen", "looking", "connecting", "live", "gone quiet", "poor signal", "off the skin", "lost, reconnecting", "not found"]),
        ),
        Control::new("bpm", "Heart-rate strap", "Heart rate", Kind::Range { min: 30, max: 220, unit: "bpm" }),
    ];
    const REAL: &'static str = "The pages, where each press leads, the timeouts, the sensor picker and the alarm are this release's code. \
        The button timing and what happens between pages are the simulator's, copied from the app's; the battery, phone and straps are pretend.";

    fn boot() -> Self {
        Self {
            now: 0,
            clock: None,
            nav: Nav::with(&Page::ALL),
            hold: Hold::default(),
            lit_until: None,
            note: "",
            charge: 82,
            usb: false,
            cell_mv: 4_020,
            alarm: Alarm { at: 7 * 60, on: false, spent: false, missed: false },
            ringing_since: None,
            phone: Phone::Connected,
            phone_since: 0,
            prompt: Prompt::None,
            bonded: 1,
            key: KeyNotice::None,
            strap: Strap::Live,
            strap_since: 0,
            rate: 72,
            chosen: Some(1),
            picker: None,
        }
    }

    fn sample(&mut self, now: u64, down: u32) {
        self.now = now;
        match self.hold.sample(down) {
            Held::Nothing => {}
            Held::Press { button, long } => {
                self.note = "";
                if let Some(button) = Button::from_index(button) {
                    self.press(Press { button, long });
                }
            }
            Held::Reset => self.reset(),
        }
    }

    fn set(&mut self, now: u64, control: usize, value: i32) {
        self.now = now;
        let index = usize::try_from(value).unwrap_or(0);
        let word = u16::try_from(value).unwrap_or(0);
        match control {
            CHARGE => self.charge = u8::try_from(value).unwrap_or(0),
            USB => self.usb = value != 0,
            CELL => self.cell_mv = u32::from(word),
            ALARM_ON => {
                if value == 0 && self.ringing_since.take().is_some() {
                    self.lit_until = None;
                }
                self.set_alarm(Alarm { on: value != 0, ..self.alarm });
            }
            ALARM_AT => self.set_alarm(Alarm { at: word, ..self.alarm }),
            ALARM_STATE => {
                self.ringing_since = None;
                self.alarm.missed = value == 2;
                if value == 1 {
                    self.ring();
                }
            }
            PHONE => self.phone_now(PHONES[index]),
            BONDED => self.bonded = u8::try_from(value).unwrap_or(0),
            NOTICE => {
                self.key = match value {
                    1 => KeyNotice::OldKey(0, 1),
                    2 => KeyNotice::LostBond,
                    _ => KeyNotice::None,
                }
            }
            STRAP => {
                self.strap_now(STRAP_STATES[index]);
                self.chosen = (self.strap != Strap::None).then(|| self.chosen.unwrap_or(1));
            }
            RATE => self.rate = word,
            _ => {}
        }
    }

    fn show(&mut self, now: u64, page: usize) {
        self.now = now;
        self.show_page(Page::ALL[page]);
    }

    fn clock_set(&mut self, _: Option<i64>, local_s: Option<i64>) {
        if let Some(s) = local_s {
            self.alarm = self.alarm.settled(minute_of_day(civil_of_seconds(s)));
        }
    }

    fn tick(&mut self, now: u64, local_s: Option<i64>) {
        self.now = now;
        self.clock = local_s.map(civil_of_seconds);
        self.follow_clock();
        self.radio();
        if self.ringing_since.is_some_and(|at| now >= at + u64::from(ALARM_FOR_MS)) {
            self.ringing_since = None;
            self.lit_until = None;
        }
        if self.lit_until.is_some_and(|at| now >= at) {
            self.lit_until = None;
        }
        if let Some(page) = held(self.pairing(), self.ringing_since.is_some()) {
            self.show_page(page);
        }
        if let Some(left) = self.nav.tick(now, self.pairing()) {
            self.left(left);
        }
    }

    fn draw(&self, frame: &mut [u8]) {
        pages::render(frame, &self.glass());
    }

    fn view(&self) -> View {
        let index = |i: Option<usize>| i32::try_from(i.unwrap_or(0)).unwrap_or(0);
        View {
            page: self.nav.page().name(),
            lines: self.glass().lines().map(|l| l.text().to_owned()).collect(),
            buttons: ["Up", "Down", "Back", "Select"],
            values: vec![
                self.charge.into(),
                self.usb.into(),
                self.cell_mv.cast_signed(),
                self.alarm.on.into(),
                self.alarm.at.into(),
                if self.ringing_since.is_some() { 1 } else { i32::from(self.alarm.missed) * 2 },
                index(PHONES.iter().position(|&p| p == self.phone)),
                self.bonded.into(),
                match self.key {
                    KeyNotice::None => 0,
                    KeyNotice::OldKey(..) => 1,
                    KeyNotice::LostBond => 2,
                },
                index(STRAP_STATES.iter().position(|&s| s == if self.strap == Strap::Relinking { Strap::Finding } else { self.strap })),
                self.rate.into(),
            ],
            light: self.lit_until.is_some() || self.ringing_since.is_some(),
            note: self.note,
        }
    }
}

impl Simulator {
    fn press(&mut self, press: Press) {
        if self.ringing_since.take().is_some() {
            self.lit_until = Some(self.now + LIT_FOR_MS);
            return;
        }
        self.alarm.missed = false;
        if !press.long {
            self.lit_until = Some(self.now + LIT_FOR_MS);
        }
        if !press.long && press.button == Button::Back && self.nav.page() == Page::Picker && self.picker.as_mut().is_some_and(|(p, _)| p.back()) {
            self.nav.show(Page::Picker, self.now);
            return;
        }
        let action = action(self.nav.page(), press, self.pairing());
        self.nav.press(press, self.now);
        if let Some(action) = action {
            self.act(action);
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::ToggleBluetooth => self.phone_now(if self.phone == Phone::Off { Phone::Starting } else { Phone::Off }),
            Action::Compare(yes) => {
                if self.prompt.answer(yes, self.now) {
                    self.phone_now(if yes { Phone::Connected } else { Phone::Discoverable });
                    self.bonded = (self.bonded + u8::from(yes)).min(8);
                    if yes {
                        self.key.clear();
                    }
                }
            }
            Action::OpenPicker => self.open_picker(),
            Action::Move(by) => {
                if let Some((p, _)) = &mut self.picker {
                    p.step(by.into());
                }
            }
            Action::Pick => self.pick(),
            Action::LeavePicker => self.picker = None,
        }
    }

    fn open_picker(&mut self) {
        let chosen = self.chosen.filter(|_| self.radio_up()).map(|i| (i, Name::of(STRAPS[i].2.as_bytes())));
        let mut picker = Picker::open(chosen, self.strap == Strap::NotFound);
        if matches!(self.phone, Phone::Off | Phone::Fault) {
            picker.ended(true);
        }
        self.picker = Some((picker, self.now));
    }

    fn pick(&mut self) {
        let Some((picker, _)) = &mut self.picker else { return };
        match picker.pick() {
            None | Some(Choice::ChosenPage) => return,
            Some(Choice::LookAgain) => return self.open_picker(),
            Some(Choice::Sensor(i)) => {
                self.chosen = Some(i);
                self.strap_now(Strap::Finding);
            }
            Some(Choice::TryAgain) => self.strap_now(Strap::Finding),
            Some(Choice::Forget) => {
                self.chosen = None;
                self.strap_now(Strap::None);
            }
        }
        self.picker = None;
        self.show_page(Page::Sensor);
    }

    fn show_page(&mut self, page: Page) {
        let before = self.nav.page();
        if self.nav.show(page, self.now) {
            self.left(before);
        }
    }

    fn left(&mut self, page: Page) {
        if page == Page::Picker {
            self.picker = None;
        }
    }

    fn reset(&mut self) {
        self.nav = Nav::with(&Page::ALL);
        self.picker = None;
        self.lit_until = None;
        self.ringing_since = None;
        self.prompt = Prompt::None;
        self.key.clear();
        if self.strap != Strap::None {
            self.strap_now(Strap::Finding);
        }
        if self.phone != Phone::Off {
            self.phone_now(Phone::Starting);
        }
        self.note = Hold::RESET_NOTE;
    }

    fn follow_clock(&mut self) {
        let Some(now) = self.clock.map(minute_of_day) else { return };
        let (found, after) = self.alarm.check(now, 0);
        self.alarm = after;
        if found == Found::Ring {
            self.ring();
        }
    }

    fn set_alarm(&mut self, alarm: Alarm) {
        let alarm = Alarm { missed: false, spent: false, ..alarm };
        self.alarm = self.clock.map_or(alarm, |c| alarm.settled(minute_of_day(c)));
    }

    fn ring(&mut self) {
        self.ringing_since = Some(self.now);
        self.alarm.missed = false;
        self.left(self.nav.page());
        self.nav = Nav::with(&Page::ALL);
    }

    fn phone_now(&mut self, phone: Phone) {
        let was_up = self.radio_up();
        self.phone = phone;
        self.phone_since = self.now;
        self.prompt = match phone {
            Phone::Compare => Prompt::Waiting(Pairing::Compare, DIGITS, self.now),
            Phone::Passkey => Prompt::Waiting(Pairing::Passkey, DIGITS, self.now),
            _ => Prompt::None,
        };
        let up = self.radio_up();
        if up && !was_up {
            match self.strap {
                Strap::None | Strap::NotFound => {}
                Strap::Finding => self.strap_now(Strap::Finding),
                _ => self.strap_now(Strap::Relinking),
            }
            if self.picker.is_some_and(|(p, _)| p.scan == Scan::Looking) {
                self.open_picker();
            }
        }
        if matches!(phone, Phone::Off | Phone::Fault) {
            self.key.clear();
        }
        if !up {
            if let Some((p, _)) = &mut self.picker {
                p.radio_off();
            }
        }
    }

    fn strap_now(&mut self, strap: Strap) {
        self.strap = strap;
        self.strap_since = self.now;
    }

    fn radio_up(&self) -> bool {
        !matches!(self.phone, Phone::Off | Phone::Starting | Phone::Fault)
    }

    fn pairing(&self) -> Option<Pairing> {
        self.prompt.waiting(self.now).map(|(pairing, _)| pairing)
    }

    /// What the radio would do by itself.
    fn radio(&mut self) {
        if self.phone == Phone::Starting && self.now >= self.phone_since + 1_500 {
            self.phone_now(Phone::Discoverable);
        }
        if self.phone == Phone::Fault && self.now >= self.phone_since + u64::from(FAULT_RETRY.0) {
            self.phone_now(Phone::Starting);
        }
        if matches!(self.phone, Phone::Compare | Phone::Passkey) && self.pairing().is_none() {
            self.phone_now(Phone::Discoverable);
        }
        let up = self.radio_up();
        if up && self.now >= self.strap_since + 2_000 {
            match self.strap {
                Strap::Finding | Strap::Relinking => self.strap_now(Strap::Connecting),
                Strap::Connecting => self.strap_now(Strap::Live),
                _ => {}
            }
        }
        if let Some((picker, since)) = self.picker.as_mut().filter(|_| up) {
            for (i, &(after, rssi, name)) in STRAPS.iter().enumerate() {
                if self.now >= *since + after {
                    picker.heard(i, rssi, Some(name.as_bytes()), true);
                }
            }
            if self.now >= *since + SCAN_MS {
                picker.ended(false);
            }
        }
    }

    /// As the core would report it.
    fn core(&self) -> Core {
        let since = Millis(u32::try_from(self.now - self.phone_since).unwrap_or(u32::MAX));
        let retry_at = Instant(0);
        // The app's other pages hear of the radio only once it has started.
        let (radio, phone) = match self.phone {
            Phone::Off => (RadioStatus::Off, PhoneStatus::Off),
            Phone::Starting => (RadioStatus::Off, PhoneStatus::Unreachable { reason: Unreachable::Starting, since }),
            Phone::Discoverable => (RadioStatus::Ok, PhoneStatus::Discoverable { interval_ms: None }),
            Phone::Connecting => (RadioStatus::Ok, PhoneStatus::Securing),
            Phone::Compare | Phone::Passkey => (RadioStatus::Ok, PhoneStatus::Pairing { value: DIGITS, left: Millis(0) }),
            Phone::Connected => (RadioStatus::Ok, PhoneStatus::Connected),
            Phone::Fault => (RadioStatus::Fault(FaultCause::StartFailed), PhoneStatus::Fault { cause: FaultCause::StartFailed, retry_at }),
        };
        let mut peers = [None; MAX_PERIPHERALS];
        peers[0] = self.strap_state().map(|state| PeerStatus { kind: HEART_RATE.kind, unit: HEART_RATE.unit, state });
        Core { radio, phone, peers, plan: PlanHealth::Ok, drift: Millis(0) }
    }

    fn strap_state(&self) -> Option<PeerState> {
        let since = Millis(u32::try_from(self.now - self.strap_since).unwrap_or(u32::MAX));
        Some(match self.strap {
            Strap::None => return None,
            Strap::Finding => PeerState::Finding { slow: false, since },
            Strap::Connecting => PeerState::Connecting,
            Strap::Live => PeerState::Live { value: self.rate, age: Millis(0), current: true },
            Strap::Quiet => {
                let age = Millis(since.0.saturating_add(HEART_RATE.quiet.0));
                PeerState::Quiet { value: (age <= HIDE_AFTER).then_some(self.rate), age }
            }
            Strap::Unstable => PeerState::Unstable { value: Some(self.rate), age: Millis(0), current: true },
            Strap::NoContact => PeerState::NoContact,
            Strap::Reconnecting | Strap::Relinking => PeerState::Reconnecting { since, attempts: 2 },
            Strap::NotFound => PeerState::Stopped(StopReason::NotFound),
        })
    }

    fn glass(&self) -> Glass {
        let (locale, faces) = (&EN_GB, FACES);
        let core = self.core();
        let (glass, _) = match self.nav.page() {
            Page::Face => pages::compose(
                &pages::Status {
                    clock: self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: c.second }),
                    date: self.clock.map(|c| Date { year: c.year, month: c.month, day: c.day }),
                    soc_pct: Some(self.charge),
                    alarm: self.alarm.on.then(|| Clock { h: self.alarm.hour(), m: self.alarm.minute(), s: 0 }),
                    ringing: self.ringing_since.is_some(),
                    missed: self.alarm.missed,
                    see_bluetooth: self.key.shown() || self.phone == Phone::Fault,
                    row: Row::of(&core),
                },
                locale,
                faces,
            ),
            Page::Battery => pages::compose_battery(&Battery { soc_pct: Some(self.charge), cell_mv: Some(self.cell_mv), external: Some(self.usb) }, locale, faces),
            Page::Bluetooth => pages::compose_bluetooth(&self.bluetooth(core.phone), locale, faces),
            Page::Sensor => pages::compose_sensor(&Sensor::of(&core), locale, faces),
            Page::Picker => pages::compose_picker(&self.picker_view(), locale, faces),
            Page::About => {
                let image = sim::image!();
                pages::compose_about(&About { version: image.version, build: image.build, crc: image.crc }, locale, faces)
            }
        };
        glass
    }

    fn bluetooth(&self, phone: PhoneStatus) -> Bluetooth {
        let retry_s = u64::from(FAULT_RETRY.0 / 1000).saturating_sub((self.now - self.phone_since) / 1000);
        let retry = self.clock.filter(|_| self.phone == Phone::Fault).map(|c| {
            let s = (u64::from(c.hour) * 3600 + u64::from(c.minute) * 60 + u64::from(c.second) + retry_s) % 86_400;
            Clock { h: u8::try_from(s / 3600).unwrap_or(0), m: u8::try_from(s / 60 % 60).unwrap_or(0), s: 0 }
        });
        Bluetooth {
            phone,
            prompt: self.prompt.waiting(self.now).map(|(pairing, digits)| match pairing {
                Pairing::Compare => pages::Prompt::Compare(digits),
                Pairing::Passkey => pages::Prompt::Passkey(digits),
            }),
            bonded: Some(self.bonded),
            key: match self.key {
                KeyNotice::None => None,
                KeyNotice::OldKey(..) => Some(pages::KeyNotice::OldKey),
                KeyNotice::LostBond => Some(pages::KeyNotice::LostBond),
            },
            retry,
        }
    }

    fn picker_view(&self) -> pages::Picker {
        let Some((picker, _)) = &self.picker else { return pages::Picker::window(&[], 0, PickerScan::Looking) };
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
        pages::Picker { page, ..pages::Picker::window(&rows, picker.selected(), scan) }
    }
}

sim::export!(Simulator);
