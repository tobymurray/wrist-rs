//! A page as the firmware draws it, as raw ABGR2222 bytes, to compare with `page dump`:
//!
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 07:00 face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 recording face.raw
//!     cargo run -p wrist-display --example face -- 09:11 2026-10-23 100 swiss white face.raw
//!     cargo run -p wrist-display --example face -- ringing 09:11 ringing.raw
//!     cargo run -p wrist-display --example face -- battery 100 usb battery.raw
//!     cargo run -p wrist-display --example face -- system mirrored system.raw
//!     cargo run -p wrist-display --example face -- about 0.1.0 5784ec72019b about.raw
//!     cargo run -p wrist-display --example face -- bluetooth pairing compare:042517 2 bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth discoverable - old-key bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth discoverable - lost-bond bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth on - 2 bt.raw
//!     cargo run -p wrist-display --example face -- bluetooth secure - pairing:14:32 bt.raw
//!     cargo run -p wrist-display --example face -- restart 3 restart.raw
//!     cargo run -p wrist-display --example face -- restart now restart.raw
//!     cargo run -p wrist-display --example face -- restart turned restart.raw
//!     cargo run -p wrist-display --example face -- stress churn 7 stress.raw
//!
//! `-` for any reading draws it unset. A workout's screens are `examples/workouts.rs`'s.

use wrist_ble::policy::phone::Ask;
use wrist_logic::tuning::Worn;
use wrist_display::glass::bluetooth::compose_bluetooth;
use wrist_display::glass::face::{compose_face, compose_ringing};
use wrist_display::glass::pages::{
    compose_battery, render, About, Admission, Bluetooth, Clock, Date, KeyNotice, Restart, Status, WindowEnd, EN_GB,
};
use wrist_display::glass::system::{compose_about, compose_restart, compose_system};
use wrist_display::glass::scheme::Scheme;
use wrist_display::panel::Rotation;
use wrist_display::glass::stress::{compose_stress, Stress};
use wrist_display::glass::{HEIGHT, WIDTH};
use wrist_logic::pages::OnBluetooth;
use wrist_logic::power::ChargeNow;
use wrist_logic::wear::WearOrientation;
use wrist_display::glass::sheet::{Look, Side};

fn arg(s: &str) -> Option<&str> {
    (s != "-").then_some(s)
}

fn usage() -> ! {
    eprintln!("usage: face HH:MM YYYY-MM-DD PERCENT [ALARM-HH:MM] [missed] [see-bluetooth] [recording]");
    eprintln!("            [horizon|swiss] [white] [distinct] [large] OUT.raw");
    eprintln!("       face ringing HH:MM|- OUT.raw");
    eprintln!("       face battery PERCENT usb|cell [left] OUT.raw");
    eprintln!("       face system left|mirrored|inverted OUT.raw");
    eprintln!("       face about VERSION BUILD OUT.raw   ('-' for unset)");
    eprintln!("       face restart now|turned|SECONDS OUT.raw");
    eprintln!("       face stress KIND STEP OUT.raw");
    std::process::exit(2);
}

/// `HH:MM` as a time of day.
fn hours_minutes(t: &str) -> Clock {
    let (h, m) = t.split_once(':').expect("HH:MM");
    Clock { h: h.parse().expect("hours"), m: m.parse().expect("minutes"), s: 0 }
}

/// As worn on the left wrist, with no page under it but the face.
const LOOK: Look = Look::new(Side::Right, &EN_GB);

/// The Bluetooth page for the link, the prompt and the bonded count or notice; its pairing row
/// chosen for a window.
fn bluetooth(link: &str, prompt: &str, bonded: &str) -> (wrist_display::glass::text::Glass, wrist_display::glass::pages::Short) {
    let ask = arg(prompt).map(|p| match p.split_once(':') {
        Some(("compare", v)) => Ask::Compare(wrist_ble::SixDigits::from_low_digits(v.parse().expect("six digits"))),
        Some(("passkey", v)) => Ask::Passkey(wrist_ble::SixDigits::from_low_digits(v.parse().expect("six digits"))),
        _ => panic!("compare:NNNNNN or passkey:NNNNNN"),
    });
    let phone = {
        use wrist_ble::policy::status::{PhoneStatus, Unreachable};
        let since = wrist_ble::Millis(0);
        match link {
            "off" => PhoneStatus::Off,
            "starting" => PhoneStatus::Unreachable { reason: Unreachable::Starting, since },
            "on" => PhoneStatus::Unreachable { reason: Unreachable::Hidden, since },
            "discoverable" => PhoneStatus::Discoverable { interval_ms: None },
            "connecting" => PhoneStatus::Securing,
            "pairing" => PhoneStatus::Pairing { ask, left: since },
            "secure" => PhoneStatus::Connected,
            "failed" => PhoneStatus::Fault {
                cause: wrist_ble::policy::chip::FaultCause::StartFailed,
                retry_at: wrist_ble::Instant(0),
            },
            _ => panic!("off, starting, on, discoverable, connecting, pairing, secure or failed"),
        }
    };
    let key = match bonded {
        "old-key" => Some(KeyNotice::OldKey),
        "lost-bond" => Some(KeyNotice::LostBond),
        _ => None,
    };
    let retry = bonded.strip_prefix("retry:").map(hours_minutes);
    let by = bonded.strip_prefix("pairing:").map(hours_minutes);
    let pairing = by.map_or(Admission::Locked, |by| Admission::Until(WindowEnd::At(by)));
    let bonded = arg(bonded).filter(|_| key.is_none() && retry.is_none() && by.is_none()).map(|n| n.parse().expect("a count"));
    let up = phone.ask().map_or(OnBluetooth::Rows(usize::from(by.is_some() || key.is_some())), OnBluetooth::Asks);
    compose_bluetooth(&Bluetooth { phone, bonded, key, retry, pairing }, up, LOOK)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stress = matches!(args.first().map(String::as_str), Some("stress"));
    let (glass, short) = match args.as_slice() {
        [page, kind, step, _] if page == "stress" => compose_stress(
            Stress::parse(kind).expect("glyphs, churn, edge, full or pages"),
            step.parse().expect("a step"),
        ),
        [page, soc, input, look @ .., _] if page == "battery" => {
            let soc_pct = arg(soc).map(|s| s.parse().expect("a percentage"));
            let side = if look.iter().any(|l| l == "left") { Side::Left } else { Side::Right };
            compose_battery(ChargeNow { pct: soc_pct, unanswered_s: None }, arg(input).map(|s| s == "usb"), Some((2, 3)), Look::new(side, &EN_GB))
        }
        [page, when, _] if page == "restart" => {
            let (r, rotation) = match when.as_str() {
                "now" => (Restart::Now, Rotation::Upright),
                "turned" => (Restart::Now, Rotation::Half),
                s => (Restart::In(s.parse().expect("now, turned or seconds")), Rotation::Upright),
            };
            compose_restart(r, rotation, LOOK)
        }
        [page, wear, _] if page == "system" => {
            let wear = WearOrientation::parse(wear).expect("left, mirrored or inverted");
            compose_system(wear, Look::new(Side::worn(wear), &EN_GB))
        }
        [page, version, build, _] if page == "about" => compose_about(&About { version, build, crc: None }, LOOK),
        [page, link, prompt, bonded, _] if page == "bluetooth" => bluetooth(link, prompt, bonded),
        [page, time, _] if page == "ringing" => compose_ringing(arg(time).map(hours_minutes), LOOK),
        [time, date, soc, says @ .., _] => {
            let date = arg(date).map(|d| {
                let d: Vec<u16> = d.split('-').map(|n| n.parse().expect("a number")).collect();
                let byte = |n: u16| u8::try_from(n).expect("a field under 256");
                Date { year: d[0], month: byte(d[1]), day: byte(d[2]) }
            });
            let has = |word| says.iter().any(|s| s == word);
            let worn = if has("horizon") { Worn::Horizon } else if has("swiss") { Worn::Swiss } else { Worn::Rail };
            let dark = Scheme::ALL[usize::from(has("distinct"))];
            let look = Look { scheme: if has("white") { dark.white() } else { *dark }, large: has("large"), ..LOOK };
            compose_face(worn, &Status {
                clock: arg(time).map(hours_minutes),
                date,
                soc_pct: arg(soc).map(|s| s.parse().expect("a percentage")),
                alarm: says.iter().any(|s| s.contains(':')),
                missed: has("missed"),
                see_bluetooth: has("see-bluetooth"),
                recording: has("recording"),
            }, look)
        }
        _ => usage(),
    };
    assert!(stress || short == 0, "a line did not fit");
    let mut fb = vec![0u8; (WIDTH * HEIGHT) as usize];
    assert!(render(&mut fb, &glass));
    std::fs::write(args.last().expect("an output path"), fb).expect("write the frame");
}
