//! Every widget at every size and standing, in each scheme, ground and side, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example widgets -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_display::glass::icons::Icon;
use wrist_display::glass::pages::{render, EN_GB};
use wrist_display::glass::scheme::{Place, Scheme};
use wrist_display::glass::sheet::{Look, Sheet, Side};
use wrist_display::glass::widgets;
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_display::l10n::Msg;
use wrist_logic::picker::Name;
use wrist_logic::power::ChargeNow;
use wrist_logic::record::{Kind, Label, Record, Standing, State};

/// A name to say what is drawn, and the drawing.
type Case = (&'static str, fn(&mut Sheet));

fn known(state: Option<State>) -> Standing {
    state.map_or(Standing::Gone, Standing::Fresh)
}

/// `bpm`, old by `age_s` if that is not 0.
fn heart(age_s: u32, bpm: u32) -> Record {
    let state = State::Number(bpm);
    Record::new(Kind::HeartRate, Label::HeartRate, if age_s == 0 { Standing::Fresh(state) } else { Standing::Stale(state, age_s) })
}

fn battery(pct: u8) -> Record {
    Record::battery(ChargeNow::of(pct))
}

fn alarm(at: Option<u16>) -> Record {
    Record::new(Kind::Alarm, Label::NextAlarm, known(at.map(State::At)))
}

fn bluetooth(on: bool) -> Record {
    Record::new(Kind::Switch, Label::Bluetooth, Standing::Fresh(State::On(on)))
}

fn named(name: &str) -> Record {
    Record { label: Label::Given(Name::of(name.as_bytes())), ..heart(0, 142) }
}

fn glance(sheet: &mut Sheet, r: &Record, detail: Option<Msg>) {
    sheet.strip(Place::Glances, Some(Icon::Open), Some((1, 4)), None);
    widgets::card(sheet, r, detail);
}

fn lines(sheet: &mut Sheet, rows: [&Record; 3]) {
    sheet.strip(Place::Utilities, Some(Icon::Open), Some((1, 12)), None);
    for (i, r) in rows.into_iter().enumerate() {
        widgets::line(sheet, r, 24 + 64 * i32::try_from(i).unwrap_or(0), i == 1);
    }
}

fn marks(sheet: &mut Sheet, top: &Record, foot: &Record) {
    sheet.strip(Place::Face, None, None, None);
    let paint = sheet.look.scheme.place(Place::Face);
    widgets::mark(sheet, top, widgets::MARKS[0], paint);
    widgets::mark(sheet, foot, widgets::MARKS[1], paint);
}

const CASES: [Case; 20] = [
    ("card-battery", |s| glance(s, &battery(84), Some(Msg::BatteryOnCell))),
    ("card-battery-full", |s| glance(s, &battery(100), Some(Msg::BatteryOnUsb))),
    ("card-battery-low", |s| glance(s, &battery(9), Some(Msg::BatteryOnCell))),
    ("card-battery-low-usb", |s| glance(s, &battery(9), Some(Msg::BatteryOnUsb))),
    ("card-battery-unanswered", |s| glance(s, &Record::battery(ChargeNow { pct: Some(84), unanswered_s: Some(3_900) }), Some(Msg::BatteryOnCell))),
    ("card-battery-waiting", |s| glance(s, &Record::battery(ChargeNow::default()), Some(Msg::BatteryOnCell))),
    ("card-heart", |s| glance(s, &heart(0, 72), None)),
    ("card-heart-high", |s| glance(s, &heart(0, 148), None)),
    ("card-heart-old", |s| glance(s, &heart(190, 72), None)),
    ("card-alarm", |s| glance(s, &alarm(Some(7 * 60)), None)),
    ("card-alarm-none", |s| glance(s, &alarm(None), None)),
    ("card-bluetooth-on", |s| glance(s, &bluetooth(true), None)),
    ("card-bluetooth-off", |s| glance(s, &bluetooth(false), None)),
    ("card-satellites", |s| glance(s, &Record::new(Kind::Number, Label::Satellites, Standing::Fresh(State::Number(9))), None)),
    ("page-battery", |s| {
        s.strip(Place::Glances, None, None, None);
        widgets::page(s, &battery(84), [Msg::BatteryOnCell, Msg::BatteryCellMv { mv: 3_990 }]);
    }),
    ("lines", |s| lines(s, [&heart(0, 72), &battery(84), &alarm(Some(415))])),
    ("lines-old", |s| lines(s, [&bluetooth(true), &heart(190, 142), &alarm(None)])),
    ("lines-long", |s| lines(s, [&named("Polar H10 A1B2C3D4"), &named("WWWWWWWWWWWWWWWWWWWW"), &named("HR")])),
    ("marks", |s| marks(s, &battery(84), &heart(0, 200))),
    ("marks-old", |s| marks(s, &heart(190, 142), &Record::battery(ChargeNow::default()))),
];

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    for scheme in Scheme::ALL {
        for (ground, scheme) in [("dark", *scheme), ("white", scheme.white())] {
            for (side_name, side) in [("right", Side::Right), ("left", Side::Left)] {
                for (name, draw) in CASES {
                    let mut sheet = Sheet::new(Look { scheme, side, locale: &EN_GB, under: false, large: false });
                    draw(&mut sheet);
                    let (glass, short) = sheet.done();
                    if short != 0 {
                        eprintln!("{name}: lines {short:#b} cut");
                    }
                    let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
                    assert!(render(&mut fb, &glass));
                    std::fs::write(out.join(format!("{}-{ground}-{side_name}-{name}.raw", scheme.name)), &fb).expect("written");
                }
            }
        }
    }
}
