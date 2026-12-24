//! The 0.1 releases' one page, the face.

use sim::{Control, Held, Hold, Kind, View};
use wrist_glass::pages::{self, Clock, Date, Status};
use wrist_glass::text::Glass;
use wrist_time::{civil_of_seconds, Civil};

const LIT_FOR_MS: u64 = 3_000;

pub struct Simulator {
    now: u64,
    clock: Option<Civil>,
    hold: Hold,
    lit_until: Option<u64>,
    note: &'static str,
    charge: u8,
}

impl sim::Watch for Simulator {
    const PAGES: &'static [&'static str] = &["face"];
    const CONTROLS: &'static [Control] = &[Control { id: "charge", group: "Power", label: "Charge", kind: Kind::Range { min: 0, max: 100, unit: "%" } }];
    const REAL: &'static str = "The face is this release's code, and all there is of it: a press of any button only lights it. \
        The button timing is the simulator's, copied from the app's; the battery is pretend.";

    fn boot() -> Self {
        Self { now: 0, clock: None, hold: Hold::default(), lit_until: None, note: "", charge: 82 }
    }

    fn sample(&mut self, now: u64, down: u32) {
        self.now = now;
        match self.hold.sample(down) {
            Held::Nothing | Held::Press { long: true, .. } => {}
            Held::Press { long: false, .. } => {
                self.note = "";
                self.lit_until = Some(now + LIT_FOR_MS);
            }
            Held::Reset => {
                self.lit_until = None;
                self.note = Hold::RESET_NOTE;
            }
        }
    }

    fn set(&mut self, now: u64, _: usize, value: i32) {
        self.now = now;
        self.charge = u8::try_from(value).unwrap_or(0);
    }

    fn show(&mut self, now: u64, _: usize) {
        self.now = now;
    }

    fn tick(&mut self, now: u64, local_s: Option<i64>) {
        self.now = now;
        self.clock = local_s.map(civil_of_seconds);
        self.lit_until = self.lit_until.filter(|&at| now < at);
    }

    fn draw(&self, frame: &mut [u8]) {
        pages::render(frame, &self.glass());
    }

    fn view(&self) -> View {
        View {
            page: "face",
            lines: self.glass().lines().iter().map(|l| String::from_utf8_lossy(l.text()).into_owned()).collect(),
            buttons: ["Up", "Down", "Back", "Select"],
            values: vec![self.charge.into()],
            light: self.lit_until.is_some(),
            note: self.note,
        }
    }
}

impl Simulator {
    fn glass(&self) -> Glass {
        let (glass, _) = pages::compose(&Status {
            clock: self.clock.map(|c| Clock { h: c.hour, m: c.minute, s: c.second }),
            date: self.clock.map(|c| Date { year: c.year, month: c.month, day: c.day }),
            soc_pct: Some(self.charge),
        });
        glass
    }
}

sim::export!(Simulator);
