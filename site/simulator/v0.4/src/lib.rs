//! The 0.4 releases' pages.

use sim::{Control, Held, Hold, Kind, View};
use wrist_glass::pages::{self, About, Battery, Clock, Date, EN_GB, FACES};
use wrist_glass::text::Glass;
use wrist_haptic::ALARM_FOR_MS;
use wrist_pages::{Button, Nav, Page, Press};
use wrist_time::alarm::{minute_of_day, Alarm, Found};
use wrist_time::{civil_of_seconds, Civil};

const LIT_FOR_MS: u64 = 3_000;

const CHARGE: usize = 0;
const USB: usize = 1;
const CELL: usize = 2;
const ALARM_ON: usize = 3;
const ALARM_AT: usize = 4;
const ALARM_STATE: usize = 5;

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
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] = &["face", "battery", "about"];
    const CONTROLS: &'static [Control] = &[
        Control::new("charge", "Power", "Charge", Kind::Range { min: 0, max: 100, unit: "%" }),
        Control::new("usb", "Power", "On USB", Kind::Toggle),
        Control::new("cell", "Power", "Cell", Kind::Range { min: 3_300, max: 4_450, unit: "mV" }),
        Control::new("alarm", "Alarm", "On", Kind::Toggle),
        Control::new("alarm-at", "Alarm", "Time", Kind::Time),
        Control::new("alarm-state", "Alarm", "Now", Kind::Choice(&["quiet", "ringing", "missed"])),
    ];
    const REAL: &'static str = "The pages, where each press leads, the timeout and the alarm are this release's code. \
        The button timing and what happens between pages are the simulator's, copied from the app's; the battery is pretend.";

    fn boot() -> Self {
        Self {
            now: 0,
            clock: None,
            nav: Nav::new(),
            hold: Hold::default(),
            lit_until: None,
            note: "",
            charge: 82,
            usb: false,
            cell_mv: 4_020,
            alarm: Alarm { at: 7 * 60, on: false, spent: false, missed: false },
            ringing_since: None,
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
            _ => {}
        }
    }

    fn show(&mut self, now: u64, page: usize) {
        self.now = now;
        self.nav = Nav::new();
        while self.nav.page() != Page::ALL[page] {
            self.nav.press(Press { button: Button::Down, long: false }, now);
        }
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
        if self.ringing_since.is_some_and(|at| now >= at + u64::from(ALARM_FOR_MS)) {
            self.ringing_since = None;
            self.lit_until = None;
        }
        self.lit_until = self.lit_until.filter(|&at| now < at);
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
        self.nav.press(press, self.now);
    }

    fn reset(&mut self) {
        self.nav = Nav::new();
        self.lit_until = None;
        self.ringing_since = None;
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
        self.nav = Nav::new();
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
                },
                locale,
                faces,
            ),
            Page::Battery => pages::compose_battery(&Battery { soc_pct: Some(self.charge), cell_mv: Some(self.cell_mv), external: Some(self.usb) }, locale, faces),
            Page::About => {
                let image = sim::image!();
                pages::compose_about(&About { version: image.version, build: image.build, crc: image.crc }, locale, faces)
            }
        };
        glass
    }
}

sim::export!(Simulator);
