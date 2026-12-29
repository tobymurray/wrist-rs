//! Every row chosen in each list of pages or sports, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example lists -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_display::glass::lists::{compose_list, Values};
use wrist_display::glass::pages::{render, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::pages::{LogicalButton, Nav, Page, Press};
use wrist_logic::time::alarms::{Alarm, Days, Summary};
use wrist_logic::wear::WearOrientation;

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    let values = Values { alarms: Summary::Next(Alarm::new(7, 0, Days::ONCE).unwrap()), radio: true, strap: true, wear: WearOrientation::LeftWrist };
    let white = Scheme::ALL[0].white();
    for (name, scheme, side) in [("dark", Scheme::ALL[0], Side::Right), ("white", &white, Side::Right), ("left", Scheme::ALL[0], Side::Left)] {
        for page in [Page::SportPicker, Page::Utilities, Page::Settings] {
            let look = Look { scheme, side, locale: &EN_GB, under: page == Page::Settings };
            let mut nav = Nav::new();
            nav.take(page, 0);
            for _ in 0..nav.rows().expect("a list").0.len() {
                let (rows, marked) = nav.rows().expect("a list");
                let (glass, short) = compose_list(page, &rows, marked, &values, look);
                assert_eq!(short, 0, "{} {marked} is cut", page.name());
                let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
                assert!(render(&mut fb, &glass));
                std::fs::write(out.join(format!("{name}-{}-{marked}.raw", page.name())), &fb).expect("written");
                nav.pressed(Press { button: LogicalButton::Down, long: false }, 0, 0, None, None);
            }
        }
    }
}
