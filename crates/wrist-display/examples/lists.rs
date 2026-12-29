//! The list of sports with each chosen, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example lists -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_display::glass::lists::compose_sports;
use wrist_display::glass::pages::{render, EN_GB};
use wrist_display::glass::scheme::Scheme;
use wrist_display::glass::sheet::{Look, Side};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::pages::Kind;

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    let white = Scheme::ALL[0].white();
    for (name, scheme, side) in [("dark", Scheme::ALL[0], Side::Right), ("white", &white, Side::Right), ("left", Scheme::ALL[0], Side::Left)] {
        for sport in Kind::ALL {
            let (glass, short) = compose_sports(sport, Look { scheme, side, locale: &EN_GB });
            assert_eq!(short, 0, "{sport:?} is cut");
            let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
            assert!(render(&mut fb, &glass));
            std::fs::write(out.join(format!("{name}-{}.raw", sport.word())), &fb).expect("written");
        }
    }
}
