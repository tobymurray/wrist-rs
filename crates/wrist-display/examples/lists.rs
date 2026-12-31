//! Every row chosen in each list of pages, sports or settings, and the editors, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example lists -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_display::glass::lists::{compose_edit, compose_list, Values};
use wrist_display::glass::pages::{render, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::pages::{Kind, LogicalButton, Nav, Page, Press};
use wrist_logic::time::alarms::{Alarm, Days, Summary};
use wrist_logic::tuning::{Change, Scope, Setting, Tuning};
use wrist_logic::wear::WearOrientation;

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    let cardio = Scope::Sport(Kind::Cardio);
    let mut tuning = Tuning::default();
    tuning.apply(Change::NextMode(cardio));
    tuning.apply(Change::Arrange(Kind::Running, wrist_logic::workout::LAPS, wrist_logic::screens::Arrange::Hide));
    let values = Values { alarms: Summary::Next(Alarm::new(7, 0, Days::ONCE).unwrap()), phone: wrist_ble::policy::status::PhoneStatus::Connected, strap: true, rower: true, wear: WearOrientation::LeftWrist, tuning, gps: true };
    let pages = [
        Page::SportPicker, Page::Utilities, Page::Settings, Page::SetUp(Scope::Every), Page::SetUp(cardio), Page::SetUp(Scope::Sport(Kind::Running)), Page::SetUp(Scope::Sport(Kind::Rowing)),
        Page::SetUp(Scope::Sport(Kind::Squash)), Page::Advanced(cardio), Page::Edit(cardio, Setting::Movement), Page::Edit(cardio, Setting::Band),
        Page::Edit(cardio, Setting::Horizon), Page::Edit(Scope::Every, Setting::Signal), Page::Display,
        Page::Edit(Scope::Every, Setting::MaxHeart), Page::Screens(Kind::Running), Page::Screen(Kind::Running, wrist_logic::workout::HEART),
    ];
    let white = Scheme::ALL[0].white();
    for (look, scheme, side, large) in [("dark", *Scheme::ALL[0], Side::Right, false), ("white", white, Side::Right, false), ("left", *Scheme::ALL[0], Side::Left, false), ("large", *Scheme::ALL[0], Side::Right, true)] {
        for (i, page) in pages.into_iter().enumerate() {
            let mut nav = Nav::new();
            nav.tuned(tuning, true);
            nav.take(page, 0);
            let look_as = Look { scheme, side, locale: &EN_GB, under: !matches!(page, Page::SportPicker | Page::Utilities), large };
            let draw = |name: String, (glass, short)| {
                assert_eq!(short, 0, "{name} is cut");
                let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
                assert!(render(&mut fb, &glass));
                std::fs::write(out.join(name), &fb).expect("written");
            };
            if let Page::Edit(scope, setting) = page {
                let last = setting.definition().choices.len() - 1;
                for (at, draft) in [nav.rows().expect("choices").1, last].into_iter().enumerate() {
                    draw(format!("{look}-{i:02}-{at}-edit.raw"), compose_edit(scope, setting, draft, &tuning, look_as));
                }
                continue;
            }
            for at in 0..nav.rows().expect("a list").0.len() {
                let (rows, marked) = nav.rows().expect("a list");
                draw(format!("{look}-{i:02}-{at}-{}.raw", page.name()), compose_list(page, &rows, marked, &values, look_as));
                let down = Press { button: LogicalButton::Down, long: false };
                nav.pressed(down, 0, 0, None, None);
            }
        }
    }
}
