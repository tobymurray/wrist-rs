//! The 0.5 releases' pages, with a phone that only pretends.

use sim::{Control, Held, Hold, Kind, View};
use wrist_glass::pages::{self, About, Battery, Bluetooth, Clock, Date, Radio, EN_GB, FACES};
use wrist_glass::text::Glass;
use wrist_haptic::ALARM_FOR_MS;
use wrist_pages::{action, held, Action, Button, Nav, Page, Pairing, Press, Prompt};
use wrist_time::alarm::{minute_of_day, Alarm, Found};
use wrist_time::{civil_of_seconds, Civil};

const LIT_FOR_MS: u64 = 3_000;
const DIGITS: u32 = 42_517;

const CHARGE: usize = 0;
const USB: usize = 1;
const CELL: usize = 2;
const ALARM_ON: usize = 3;
const ALARM_AT: usize = 4;
const ALARM_STATE: usize = 5;
const PHONE: usize = 6;
const BONDED: usize = 7;
const OLD_KEY: usize = 8;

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
    old_key: bool,
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] = &["face", "battery", "bluetooth", "about"];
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
        Control::new("key", "Bluetooth", "Key trouble", Kind::Choice(&["none", "phone kept an old key"])),
    ];
    const REAL: &'static str = "The pages, where each press leads, the timeout and the alarm are this release's code. \
        The button timing and what happens between pages are the simulator's, copied from the app's; the battery and phone are pretend.";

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
            old_key: false,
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
            PHONE => self.phone_now(PHONES[usize::from(word)]),
            BONDED => self.bonded = u8::try_from(value).unwrap_or(0),
            OLD_KEY => self.old_key = value != 0,
            _ => {}
        }
    }

    fn show(&mut self, now: u64, page: usize) {
        self.now = now;
        self.nav.show(Page::ALL[page], now);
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
        if self.phone == Phone::Starting && now >= self.phone_since + 1_500 || self.prompt != Prompt::None && self.pairing().is_none() {
            self.phone_now(Phone::Discoverable);
        }
        if self.ringing_since.is_some_and(|at| now >= at + u64::from(ALARM_FOR_MS)) {
            self.ringing_since = None;
            self.lit_until = None;
        }
        self.lit_until = self.lit_until.filter(|&at| now < at);
        if let Some(page) = held(self.pairing(), self.ringing_since.is_some()) {
            self.nav.show(page, now);
        }
        self.nav.tick(now);
    }

    fn draw(&self, frame: &mut [u8]) {
        pages::render(frame, &self.glass());
    }

    fn view(&self) -> View {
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
                i32::try_from(PHONES.iter().position(|&p| p == self.phone).unwrap_or(0)).unwrap_or(0),
                self.bonded.into(),
                self.old_key.into(),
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
        let action = action(self.nav.page(), press, self.pairing());
        self.nav.press(press, self.now);
        match action {
            Some(Action::ToggleBluetooth) => {
                self.phone_now(if matches!(self.phone, Phone::Off | Phone::Fault) { Phone::Starting } else { Phone::Off });
            }
            Some(Action::Compare(yes)) if self.prompt.answer(yes, self.now) => {
                self.phone_now(if yes { Phone::Connected } else { Phone::Discoverable });
                self.bonded = (self.bonded + u8::from(yes)).min(8);
                self.old_key &= !yes;
            }
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.nav = Nav::with(&Page::ALL);
        self.lit_until = None;
        self.ringing_since = None;
        self.old_key = false;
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
        self.nav = Nav::with(&Page::ALL);
    }

    fn phone_now(&mut self, phone: Phone) {
        self.old_key &= !matches!(phone, Phone::Off | Phone::Fault);
        self.phone = phone;
        self.phone_since = self.now;
        self.prompt = match phone {
            Phone::Compare => Prompt::Waiting(Pairing::Compare, DIGITS, self.now),
            Phone::Passkey => Prompt::Waiting(Pairing::Passkey, DIGITS, self.now),
            _ => Prompt::None,
        };
    }

    fn pairing(&self) -> Option<Pairing> {
        self.prompt.waiting(self.now).map(|(pairing, _)| pairing)
    }

    fn glass(&self) -> Glass {
        let (locale, faces) = (&EN_GB, FACES);
        let (glass, _) = match self.nav.page() {
            Page::Face => pages::compose(
                &pages::Status {
                    clock: self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: c.second }),
                    date: self.clock.map(|c| Date { year: c.year, month: c.month, day: c.day }),
                    soc_pct: Some(self.charge),
                    alarm: self.alarm.on.then(|| Clock { h: self.alarm.hour(), m: self.alarm.minute(), s: 0 }),
                    ringing: self.ringing_since.is_some(),
                    missed: self.alarm.missed,
                    old_key: self.old_key,
                },
                locale,
                faces,
            ),
            Page::Battery => pages::compose_battery(&Battery { soc_pct: Some(self.charge), cell_mv: Some(self.cell_mv), external: Some(self.usb) }, locale, faces),
            Page::Bluetooth => pages::compose_bluetooth(&self.bluetooth(), locale, faces),
            Page::About => {
                let image = sim::image!();
                pages::compose_about(&About { version: image.version, build: image.build, crc: image.crc }, locale, faces)
            }
        };
        glass
    }

    fn bluetooth(&self) -> Bluetooth {
        Bluetooth {
            radio: match self.phone {
                Phone::Off => Radio::Off,
                Phone::Starting => Radio::Starting,
                Phone::Discoverable => Radio::Discoverable,
                Phone::Connecting | Phone::Compare | Phone::Passkey => Radio::Connected,
                Phone::Connected => Radio::Secure,
                Phone::Fault => Radio::Failed,
            },
            prompt: self.prompt.waiting(self.now).map(|(pairing, digits)| match pairing {
                Pairing::Compare => pages::Prompt::Compare(digits),
                Pairing::Passkey => pages::Prompt::Passkey(digits),
            }),
            bonded: Some(self.bonded),
            old_key: self.old_key,
        }
    }
}

sim::export!(Simulator);
