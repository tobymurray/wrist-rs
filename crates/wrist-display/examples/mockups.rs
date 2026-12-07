//! PNGs of the face and the Bluetooth and sensor pages in each of the phone's states, and one sheet
//! of them all, labelled, to judge how Bluetooth shows on the glass:
//!
//!     cargo run -p wrist-display --features preview --example mockups -- target/mockups
//!
//! Host only: the firmware draws the same pages from the same code.

use incised_text::{faces, Style};
use inscribed_disc::color::decode;
use inscribed_disc::preview::{to_rgba, write_png, Bezel, Options};
use inscribed_disc::{Abgr2222, Surface};
use wrist_ble::policy::chip::FaultCause;
use wrist_ble::policy::plan::{Conflict, PlanHealth};
use wrist_ble::policy::profile::Kind;
use wrist_ble::policy::status::{PeerState, PeerStatus, PhoneStatus, RadioStatus, Status as Core, Unreachable};
use wrist_ble::{Instant, Millis};
use wrist_display::glass::pages::{
    compose, compose_bluetooth, compose_sensor, render, Bluetooth, Clock, Date, Prompt, Radio, Status, EN_GB, FACES,
};
use wrist_display::glass::peers::{Row, Sensor};
use wrist_display::glass::text::Glass;
use wrist_display::glass::{HEIGHT, WIDTH};

const SCALE: u32 = 2;
/// A label's height in panel pixels.
const LABEL: u32 = 20;
const COLUMNS: u32 = 4;
const GROUND: [u8; 3] = [40, 40, 40];

/// Each phone state: its name, the core's status and the radio's word for the page.
fn phones() -> Vec<(&'static str, PhoneStatus, Radio)> {
    let s = Millis::secs;
    vec![
        ("off", PhoneStatus::Off, Radio::Off),
        ("discoverable", PhoneStatus::Discoverable { interval_ms: Some(995) }, Radio::Discoverable),
        ("securing", PhoneStatus::Securing, Radio::Connected),
        ("pairing", PhoneStatus::Pairing { value: 42_517, left: s(30) }, Radio::Connected),
        ("unsecured", PhoneStatus::Unsecured { since: s(12) }, Radio::Connected),
        ("connected", PhoneStatus::Connected, Radio::Secure),
        ("fault", PhoneStatus::Fault { cause: FaultCause::KeptResetting, retry_at: Instant(0) }, Radio::Failed),
        ("unreachable", PhoneStatus::Unreachable { reason: Unreachable::Busy(Conflict::Scan), since: s(4) }, Radio::On),
    ]
}

fn core(phone: PhoneStatus, strap: Option<PeerState>) -> Core {
    let mut peers = [None; 3];
    peers[0] = strap.map(|state| PeerStatus { kind: Kind::HeartRate, unit: "bpm", state });
    let radio = match phone {
        PhoneStatus::Off => RadioStatus::Off,
        PhoneStatus::Fault { cause, .. } => RadioStatus::Fault(cause),
        _ => RadioStatus::Ok,
    };
    Core { radio, phone, peers, plan: PlanHealth::Ok, drift: Millis(0) }
}

fn face(core: &Core) -> Glass {
    let status = Status {
        clock: Some(Clock { h: 16, m: 27, s: 0 }),
        date: Some(Date { year: 2026, month: 10, day: 17 }),
        soc_pct: Some(87),
        alarm: Some(Clock { h: 7, m: 0, s: 0 }),
        row: Row::of(core),
        ..Status::default()
    };
    checked(compose(&status, &EN_GB, FACES))
}

fn checked((glass, short): (Glass, u8)) -> Glass {
    assert_eq!(short, 0, "a line did not fit: {glass:?}");
    glass
}

fn frame(glass: &Glass) -> Vec<u8> {
    let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
    assert!(render(&mut fb, glass));
    fb
}

/// `text` in white on the sheet's ground, a cell wide and [`LABEL`] panel pixels high.
fn label(text: &str) -> Vec<u8> {
    let mut fb = vec![0u8; (WIDTH * LABEL) as usize];
    let mut surface = Surface::<Abgr2222>::rect(&mut fb, WIDTH, LABEL).expect("a label's buffer");
    let face = &faces::ATKINSON_BOLD_20_ASCII;
    let x = (i32::try_from(WIDTH).unwrap() - face.measure(text).advance) / 2;
    let _ = face.draw(&mut surface, text, x, 16, Style::left(Abgr2222::WHITE, Abgr2222::BLACK));
    let mut rgba = Vec::new();
    for y in 0..LABEL * SCALE {
        for x in 0..WIDTH * SCALE {
            let rgb = decode(fb[(y / SCALE * WIDTH + x / SCALE) as usize]);
            rgba.extend_from_slice(&if rgb == [0, 0, 0] { GROUND } else { rgb });
            rgba.push(255);
        }
    }
    rgba
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("an output directory"));
    std::fs::create_dir_all(&dir).expect("the output directory");
    let opts = Options { scale: SCALE, bezel: Bezel::Fill(GROUND) };
    let mut cells: Vec<(String, Vec<u8>)> = Vec::new();
    let mut save = |name: String, glass: &Glass| {
        let rgba = to_rgba(&frame(glass), WIDTH, HEIGHT, opts);
        let path = dir.join(format!("{name}.png"));
        write_png(&path, &rgba, WIDTH * SCALE, HEIGHT * SCALE).expect("write a mock-up");
        println!("{}", path.display());
        cells.push((name, rgba));
    };
    for (name, phone, radio) in phones() {
        save(format!("face-{name}"), &face(&core(phone, None)));
        let prompt = matches!(phone, PhoneStatus::Pairing { .. }).then_some(Prompt::Compare(42_517));
        let retry = (radio == Radio::Failed).then_some(Clock { h: 14, m: 5, s: 0 });
        let bt = Bluetooth { radio, prompt, bonded: Some(3), old_key: false, retry, phone };
        save(format!("bluetooth-{name}"), &checked(compose_bluetooth(&bt, &EN_GB, FACES)));
    }
    let live = PeerState::Live { value: 72, age: Millis(500), current: true };
    let finding = PeerState::Finding { slow: false, since: Millis::secs(3) };
    let dropped = PeerState::Stopped(wrist_ble::policy::peripheral::StopReason::KeptDropping);
    for (name, phone, strap) in [
        ("face-connected+strap", PhoneStatus::Connected, live),
        ("face-resting+strap", PhoneStatus::Discoverable { interval_ms: Some(995) }, live),
        ("face-resting+finding", PhoneStatus::Discoverable { interval_ms: Some(995) }, finding),
    ] {
        save(name.into(), &face(&core(phone, Some(strap))));
    }
    for (name, strap) in [("live", live), ("finding", finding), ("kept-dropping", dropped)] {
        save(format!("sensor-{name}"), &checked(compose_sensor(&Sensor::of(&core(PhoneStatus::Connected, Some(strap))), &EN_GB, FACES)));
    }

    let (cw, ch) = (WIDTH * SCALE, (HEIGHT + LABEL) * SCALE);
    let gutter = 8;
    let rows = u32::try_from(cells.len()).unwrap().div_ceil(COLUMNS);
    let (sw, sh) = (COLUMNS * cw + (COLUMNS + 1) * gutter, rows * ch + (rows + 1) * gutter);
    let mut sheet: Vec<u8> = std::iter::repeat_n([GROUND[0], GROUND[1], GROUND[2], 255], (sw * sh) as usize).flatten().collect();
    for (i, (name, rgba)) in cells.iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        let (x0, y0) = (gutter + i % COLUMNS * (cw + gutter), gutter + i / COLUMNS * (ch + gutter));
        let text = label(name);
        for (src, y, height) in [(&text, y0, LABEL * SCALE), (rgba, y0 + LABEL * SCALE, HEIGHT * SCALE)] {
            for row in 0..height {
                let from = (row * cw * 4) as usize;
                let to = (((y + row) * sw + x0) * 4) as usize;
                sheet[to..to + (cw * 4) as usize].copy_from_slice(&src[from..from + (cw * 4) as usize]);
            }
        }
    }
    let path = dir.join("sheet.png");
    write_png(&path, &sheet, sw, sh).expect("write the sheet");
    println!("{}", path.display());
}
