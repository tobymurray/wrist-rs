//! Every page but the lists and the workout, as raw ABGR2222 bytes:
//!
//!     cargo run -p wrist-display --example pages -- OUT-DIRECTORY

use std::path::PathBuf;

use wrist_display::glass::pages::render;
use wrist_display::glass::{HEIGHT, WIDTH};

#[path = "../tests/shown/mod.rs"]
mod shown;

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("a directory"));
    std::fs::create_dir_all(&out).expect("a directory to write in");
    for (i, (what, glass)) in shown::shown().into_iter().enumerate() {
        let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
        assert!(render(&mut fb, &glass));
        std::fs::write(out.join(format!("{i:02} {what}.raw")), &fb).expect("written");
    }
}
