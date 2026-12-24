//! The 0.3 releases' pages.

use sim::{Control, Held, Hold, Kind, View};
use wrist_glass::pages::{self, About, Battery, Clock, Date, EN_GB, FACES};
use wrist_glass::text::Glass;
use wrist_pages::{Button, Nav, Page, Press};
use wrist_time::{civil_of_seconds, Civil};

const LIT_FOR_MS: u64 = 3_000;

const CHARGE: usize = 0;
const USB: usize = 1;
const CELL: usize = 2;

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
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] = &["face", "battery", "about"];
    const CONTROLS: &'static [Control] = &[
        Control::new("charge", "Power", "Charge", Kind::Range { min: 0, max: 100, unit: "%" }),
        Control::new("usb", "Power", "On USB", Kind::Toggle),
        Control::new("cell", "Power", "Cell", Kind::Range { min: 3_300, max: 4_450, unit: "mV" }),
    ];
    const REAL: &'static str = "The pages, where each press leads and the timeout are this release's code. \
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

    fn tick(&mut self, now: u64, local_s: Option<i64>) {
        self.now = now;
        self.clock = local_s.map(civil_of_seconds);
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
            ],
            light: self.lit_until.is_some(),
            note: self.note,
        }
    }
}

impl Simulator {
    fn press(&mut self, press: Press) {
        if !press.long {
            self.lit_until = Some(self.now + LIT_FOR_MS);
        }
        self.nav.press(press, self.now);
    }

    fn reset(&mut self) {
        self.nav = Nav::new();
        self.lit_until = None;
        self.note = Hold::RESET_NOTE;
    }

    fn glass(&self) -> Glass {
        let (locale, faces) = (&EN_GB, FACES);
        let (glass, _) = match self.nav.page() {
            Page::Face => pages::compose(
                &pages::Status {
                    clock: self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: c.second }),
                    date: self.clock.map(|c| Date { year: c.year, month: c.month, day: c.day }),
                    soc_pct: Some(self.charge),
                },
                locale,
                faces,
            ),
            Page::Battery => pages::compose_battery(&Battery { soc_pct: Some(self.charge), cell_mv: Some(self.cell_mv), external: Some(self.usb) }, locale, faces),
            Page::About => {
                let image = sim::image!();
                pages::compose_about(&About { version: image.version, build: image.build }, locale, faces)
            }
        };
        glass
    }
}

sim::export!(Simulator);
