//! Every face, worn and being chosen, and the alarm, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example faces -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_logic::tuning::Worn;
use wrist_display::glass::face::{compose_choosing, compose_face, compose_ringing};
use wrist_display::glass::pages::{render, Status, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::text::Glass;
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_display::l10n::{Clock, Date};

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    let at = |h, m| Some(Clock { h, m, s: 0 });
    let day = |day| Some(Date { year: 2026, month: 12, day });
    let s = Status { clock: at(16, 27), date: day(26), soc_pct: Some(84), alarm: true, ..Status::default() };
    let white = Scheme::ALL[0].white();
    let draw = |name: &str, i: usize, (glass, short): (Glass, u8)| {
        if short != 0 {
            eprintln!("{name}-{i:02} is cut: {short:#x}");
        }
        let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
        assert!(render(&mut fb, &glass));
        std::fs::write(out.join(format!("{name}-{i:02}.raw")), &fb).expect("written");
    };
    for (name, scheme, side, large) in [("dark", *Scheme::ALL[0], Side::Right, false), ("white", white, Side::Right, false), ("left", *Scheme::ALL[0], Side::Left, false), ("large", *Scheme::ALL[0], Side::Right, true)] {
        let look = Look { scheme, side, locale: &EN_GB, under: false, large };
        for worn in Worn::ALL {
            let screens = [
                s,
                Status { clock: at(1, 11), date: day(2), alarm: false, soc_pct: Some(100), ..s },
                Status { clock: at(20, 8), recording: true, ..s },
                Status { missed: true, clock: at(6, 5), ..s },
                Status { see_bluetooth: true, soc_pct: Some(9), clock: at(12, 0), ..s },
                Status::default(),
                Status { soc_pct: Some(35), clock: at(10, 10), date: day(30), ..s },
            ];
            for (i, s) in screens.iter().enumerate() {
                draw(&format!("{name}-{worn:?}"), i, compose_face(worn, s, look));
            }
            draw(&format!("{name}-{worn:?}"), 7, compose_choosing(worn, &s, look));
        }
        draw(name, 0, compose_ringing(at(7, 0), look));
    }
}
